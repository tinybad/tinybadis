// tinybadis. Local analytics, independent of GPUI and of Redis connectivity.
// This module deliberately retains summaries and never stores Redis values.
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, LazyLock, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
pub const MIB: f64 = 1_048_576.;
#[derive(Clone, Default, Debug)]
pub struct Point {
    pub ts: i64,
    pub used: u64,
    pub lag: u64,
    pub ops: u64,
    pub clients: u64,
    pub blocked: u64,
    pub evicted: u64,
    pub rejected: u64,
    pub accepted: u64,
    pub cpu: f64,
    pub hits: u64,
    pub misses: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Reading {
    pub risk: u8,
    pub symptoms: Vec<&'static str>,
    pub hit: Option<f64>,
    pub cpu: Option<f64>,
}
pub fn read(prev: Option<&Point>, p: &Point, limit: u64) -> Reading {
    let mut r = Reading::default();
    let mut flag = |name, weight| {
        r.symptoms.push(name);
        r.risk += weight;
    };
    if p.lag >= 30 {
        flag("latency", 20);
    }
    if p.blocked > 0 {
        flag("blocked", 5);
    }
    if limit > 0 && p.used as f64 / limit as f64 >= 0.85 {
        flag("capacity", 20);
    }
    if let Some(a) = prev.filter(|a| a.ts < p.ts) {
        let secs = (p.ts - a.ts) as f64 / 1000.;
        if p.evicted > a.evicted {
            flag("eviction", 20);
        }
        if p.rejected > a.rejected {
            flag("rejected", 20);
        }
        if p.accepted.saturating_sub(a.accepted) as f64 / secs > 50.
            && p.accepted.saturating_sub(a.accepted) > p.clients / 2
        {
            flag("churn", 10);
        }
        if p.cpu >= a.cpu {
            r.cpu = Some((p.cpu - a.cpu) / secs * 100.);
        }
        if p.hits >= a.hits && p.misses >= a.misses {
            let hits = (p.hits - a.hits) as f64;
            let total = hits + (p.misses - a.misses) as f64;
            if total > 0. {
                r.hit = Some(hits / total * 100.);
            }
        }
    }
    r
}

// Regression against elapsed hours, not sample number. Reject short or
// sparse windows and weak fits for time-to-limit projections.
#[derive(Debug)]
pub struct Forecast {
    pub slope: f64,
    pub r2: f64,
    pub hours: Option<f64>,
}
pub fn forecast(points: &[Point], limit: u64) -> Option<Forecast> {
    let first = points.first()?;
    let last = points.last()?;
    let span = last.ts - first.ts;
    if points.len() < 6
        || span < 300_000
        || points
            .windows(2)
            .any(|w| w[1].ts <= w[0].ts || w[1].ts - w[0].ts > span / 2)
    {
        return None;
    }
    let n = points.len() as f64;
    let (mut sx, mut sy, mut xx, mut yy, mut xy) = (0., 0., 0., 0., 0.);
    for p in points {
        let x = (p.ts - first.ts) as f64 / 3_600_000.;
        let y = (p.used as f64 - first.used as f64) / MIB;
        sx += x;
        sy += y;
        xx += x * x;
        yy += y * y;
        xy += x * y;
    }
    let vx = xx - sx * sx / n;
    let vy = yy - sy * sy / n;
    let cov = xy - sx * sy / n;
    let slope = cov / vx;
    let r2 = if vy > 0. {
        (cov * cov / (vx * vy)).clamp(0., 1.)
    } else {
        0.
    };
    let hours = (r2 >= 0.6 && slope > 0. && limit > last.used).then(|| (limit - last.used) as f64 / MIB / slope);
    Some(Forecast { slope, r2, hours })
}

#[derive(Default, Clone, Debug)]
pub struct Group {
    pub keys: u64,
    pub bytes: u64,
    pub permanent: u64,
}
#[derive(Default, Debug)]
pub struct Scan {
    pub at: i64,
    pub ratio: f32,
    pub total: Group,
    pub groups: HashMap<String, Group>,
    pub expiry: BTreeMap<i64, u64>,
    pub jitter: BTreeMap<i64, u64>,
    pub slots: HashMap<u16, u64>,
}
fn slot(key: &str) -> u16 {
    // Redis Cluster hash tag semantics, CRC16/XMODEM.
    let tag = key
        .split_once('{')
        .and_then(|(_, s)| s.split_once('}'))
        .map(|(s, _)| s)
        .filter(|s| !s.is_empty())
        .unwrap_or(key);
    let mut crc = 0u16;
    for b in tag.bytes() {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc % 16384
}
impl Scan {
    pub fn add(&mut self, key: &str, bytes: u64, ttl: i64, separator: &str, ts: i64) {
        if ttl == -2 {
            return;
        }
        let mut name = if separator.is_empty() {
            None
        } else {
            key.split_once(separator).map(|(a, _)| a)
        }
        .unwrap_or("∅");
        if name.len() > 100 || (!self.groups.contains_key(name) && self.groups.len() >= 1024) {
            name = "…";
        }
        for g in [&mut self.total, self.groups.entry(name.into()).or_default()] {
            g.keys += 1;
            g.bytes += bytes;
            g.permanent += u64::from(ttl == -1);
        }
        let s = slot(key);
        *self.slots.entry(s).or_default() += bytes;
        if (0..86400).contains(&ttl) {
            let expire = ts.saturating_add(ttl);
            *self.expiry.entry(expire / 300).or_default() += 1;
            // Five-minute bins. Model a repeatable [0, 30 min) spread
            // without changing any actual expiration.
            let h = key
                .bytes()
                .fold(2166136261u32, |h, b| (h ^ u32::from(b)).wrapping_mul(16777619));
            *self.jitter.entry((expire + i64::from(h % 1800)) / 300).or_default() += 1;
        }
    }
    pub fn growth(&self, prev: &Scan) -> Vec<(String, f64)> {
        if self.ratio <= 0. || prev.ratio <= 0. {
            return vec![];
        }
        let mut rows: Vec<_> = self
            .groups
            .iter()
            .map(|(k, g)| {
                let before = prev.groups.get(k).map_or(0, |g| g.bytes);
                (
                    k.clone(),
                    (g.bytes as f64 / self.ratio as f64 - before as f64 / prev.ratio as f64) / MIB,
                )
            })
            .collect();
        rows.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        rows
    }
}

#[derive(Clone, Debug, Default)]
pub struct App {
    pub connections: u64,
    pub idle: u64,
    pub blocked: u64,
    pub out: u64,
    pub young: u64,
    pub commands: u64,
    pub tx: u64,
    pub matched: u64,
    pub seconds: i64,
}
#[derive(Default)]
pub struct Clients {
    pub at: i64,
    pub apps: BTreeMap<String, App>,
    // node + id distinguishes pooled connections across shards
    counters: HashMap<(String, u64), (String, u64, u64)>,
}
impl Clients {
    pub fn ingest(&mut self, node: &str, raw: &str) {
        for line in raw.lines() {
            let mut fields = HashMap::new();
            for (k, v) in line.split_ascii_whitespace().filter_map(|s| s.split_once('=')) {
                fields.insert(k, v);
            }
            let val = |k| fields.get(k).copied().unwrap_or_default();
            let num = |k| val(k).parse::<u64>().ok();
            let name = val("name");
            if name == "tinybadis" || name.starts_with("tinybadis:") {
                continue;
            }
            let host = val("addr").rsplit_once(':').map_or("?", |(h, _)| h);
            let mut label = if name.is_empty() {
                format!("IP {host}")
            } else {
                name.chars().take(96).collect()
            };
            if self.apps.len() >= 256 && !self.apps.contains_key(&label) {
                label = "…".into()
            }
            let app = self.apps.entry(label.clone()).or_default();
            app.connections += 1;
            app.idle += u64::from(num("idle").is_some_and(|n| n >= 1800));
            app.blocked += u64::from(val("flags").contains('b'));
            app.out = app.out.saturating_add(num("omem").unwrap_or_default());
            app.young += u64::from(num("age").is_some_and(|n| n < 10));
            if self.counters.len() < 10000
                && let (Some(id), Some(commands), Some(tx)) = (num("id"), num("tot-cmds"), num("tot-net-out"))
            {
                self.counters.insert((node.into(), id), (label, commands, tx));
            }
        }
    }
    pub fn compare(&mut self, prev: &Self) {
        if self.at <= prev.at || self.at - prev.at > 300 {
            return;
        }
        for (id, (label, n, tx)) in &self.counters {
            if let Some((old, m, rx)) = prev.counters.get(id)
                && label == old
                && n >= m
                && tx >= rx
            {
                let a = self.apps.get_mut(label).unwrap();
                a.commands = a.commands.saturating_add(n - m);
                a.tx = a.tx.saturating_add(tx - rx);
                a.seconds = self.at - prev.at;
                a.matched += 1;
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct Node {
    pub name: String,
    pub used: u64,
    pub ops: u64,
    pub limit: u64,
}
#[derive(Default)]
struct Session {
    clients: Arc<Clients>,
    nodes: Arc<Vec<Node>>,
    scans: HashMap<usize, VecDeque<Arc<Scan>>>,
}
static STATE: LazyLock<Mutex<HashMap<String, Session>>> = LazyLock::new(Default::default);
fn update<R>(id: &str, f: impl FnOnce(&mut Session) -> R) -> R {
    let mut state = STATE.lock().unwrap();
    if state.len() >= 64
        && !state.contains_key(id)
        && let Some(key) = state.keys().next().cloned()
    {
        state.remove(&key);
    }
    f(state.entry(id.into()).or_default())
}
pub fn clear(id: &str) {
    STATE.lock().unwrap().remove(id);
}
pub fn clients(id: &str, mut c: Clients) {
    let prev = update(id, |s| s.clients.clone());
    c.compare(&prev);
    update(id, |s| {
        if c.at >= s.clients.at {
            s.clients = Arc::new(c)
        }
    });
}
pub fn nodes(id: &str, n: Vec<Node>) {
    update(id, |s| s.nodes = Arc::new(n));
}
pub fn scan(id: &str, db: usize, mut result: Scan, ratio: f32) {
    result.at = now();
    result.ratio = ratio;
    update(id, |s| {
        if s.scans.len() >= 4
            && !s.scans.contains_key(&db)
            && let Some(key) = s.scans.keys().next().copied()
        {
            s.scans.remove(&key);
        }
        let q = s.scans.entry(db).or_default();
        q.push_front(Arc::new(result));
        q.truncate(2);
    });
}
pub fn snapshot(id: &str, db: usize) -> (Arc<Clients>, Arc<Vec<Node>>, VecDeque<Arc<Scan>>) {
    update(id, |s| {
        (
            s.clients.clone(),
            s.nodes.clone(),
            s.scans.get(&db).cloned().unwrap_or_default(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn churn_and_counter_reset() {
        let a = Point {
            ts: 1,
            hits: 200,
            misses: 50,
            evicted: 20,
            ..Default::default()
        };
        let b = Point {
            ts: 1001,
            hits: 40,
            misses: 10,
            evicted: 1,
            accepted: 99,
            clients: 8,
            ..Default::default()
        };
        let r = read(Some(&a), &b, 0);
        assert_eq!(r.hit, None);
        assert_eq!(r.symptoms, vec!["churn"]);
    }
    #[test]
    fn linear_growth() {
        let mut p: Vec<_> = (0..7)
            .map(|i| Point {
                ts: i * 60000,
                used: i as u64 * 1048576,
                ..Default::default()
            })
            .collect();
        let f = forecast(&p, 66 * 1048576).unwrap();
        assert!((f.hours.unwrap() - 1.).abs() < 1e-5);
        assert!(forecast(&p, 0).unwrap().hours.is_none());
        p.reverse();
        assert!(forecast(&p, 99).is_none());
    }
    #[test]
    fn burst_and_slots() {
        let mut s = Scan::default();
        for i in 0..1000 {
            s.add(&format!("user:{{hot}}:{i}"), 100, 600, ":", 0)
        }
        assert_eq!(s.slots.len(), 1);
        assert_eq!(slot("123456789"), 0x31c3);
        assert_eq!(s.expiry[&2], 1000);
        assert!(*s.jitter.values().max().unwrap() < 250);
        s.add("user:k", 100, -1, ":", 0);
        assert_eq!(s.total.permanent, 1);
    }
    #[test]
    fn client_deltas() {
        let mut a = Clients {
            at: 10,
            ..Default::default()
        };
        let mut b = Clients {
            at: 12,
            ..Default::default()
        };
        a.ingest("m1", "id=1 name=app tot-cmds=20 tot-net-out=2");
        b.ingest(
            "m1",
            "id=1 name=app flags=b idle=1800 tot-cmds=30 tot-net-out=22\nid=2 name=tinybadis:v1",
        );
        b.ingest("m2", "id=1 name=app tot-cmds=30 tot-net-out=22");
        b.compare(&a);
        let g = &b.apps["app"];
        assert_eq!(
            (g.commands, g.tx, g.matched, g.connections, g.idle, g.blocked),
            (10, 20, 1, 2, 1, 1)
        );
    }
    #[test]
    fn isolation() {
        scan("x", 1, Scan::default(), 1.);
        assert!(snapshot("x", 0).2.is_empty());
        clear("x");
        assert!(snapshot("x", 1).2.is_empty());
    }
}
