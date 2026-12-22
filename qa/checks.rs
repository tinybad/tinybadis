#![cfg(test)]
#[path = "../crates/zedis-core/src/deep_link.rs"]
pub mod deep_link;
// Host-side checks for downstream modules only.
#[path = "../crates/zedis-connection/src/budget.rs"]
pub mod budget;
#[path = "../src/insights.rs"]
pub mod insights;
#[path = "../src/lab.rs"]
pub mod lab;

#[cfg(test)]
mod integration {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpStream,
        time::Instant,
    };

    fn bulk(input: &mut BufReader<TcpStream>) -> String {
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        let n = line.strip_prefix('$').unwrap().trim().parse::<usize>().unwrap();
        let mut data = vec![0; n + 2];
        input.read_exact(&mut data).unwrap();
        data.truncate(n);
        String::from_utf8(data).unwrap()
    }
    #[test]
    #[ignore = "run against an isolated local Redis with TINYBADIS_TEST_PORT"]
    fn redis_budget() {
        let port = std::env::var("TINYBADIS_TEST_PORT").unwrap().parse::<u16>().unwrap();
        let round = || async {
            budget::admitted(
                "actual",
                9000,
                1,
                |count| async move {
                    assert_eq!(count, 100);
                    let mut conn = TcpStream::connect(("127.0.0.1", port)).unwrap();
                    write!(&mut conn, "SCAN 0 COUNT {count}\r\n").unwrap();
                    let mut buf = BufReader::new(conn);
                    let mut line = String::new();
                    buf.read_line(&mut line).unwrap();
                    assert_eq!(line, "*2\r\n");
                    assert_ne!(bulk(&mut buf), "0");
                    line.clear();
                    buf.read_line(&mut line).unwrap();
                    let n = line.strip_prefix('*').unwrap().trim().parse::<usize>().unwrap();
                    for _ in 0..n {
                        assert!(bulk(&mut buf).starts_with("order:"));
                    }
                    Ok::<_, ()>(n)
                },
                |n| *n,
            )
            .await
            .unwrap()
        };
        budget::set_mode("actual", budget::Mode::Quiet);
        let time = Instant::now();
        let (a, b) = smol::block_on(smol::future::zip(round(), round()));
        assert!(time.elapsed().as_millis() >= 250);
        assert_eq!(budget::policy("actual").returned, (a + b) as u64);
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(b"CLIENT SETNAME checkout\r\nCLIENT LIST\r\n").unwrap();
        let mut buf = BufReader::new(stream);
        let mut line = String::new();
        buf.read_line(&mut line).unwrap();
        let mut clients = insights::Clients::default();
        clients.ingest("master", &bulk(&mut buf));
        assert_eq!(clients.apps["checkout"].connections, 1);
        assert_eq!(clients.apps["checkout"].matched, 0);
    }
    #[test]
    #[ignore = "requires isolated fixture"]
    fn cursor_completes_without_skips() {
        use std::collections::HashSet;
        let port = std::env::var("TINYBADIS_TEST_PORT").unwrap().parse::<u16>().unwrap();
        let mut conn = BufReader::new(TcpStream::connect(("127.0.0.1", port)).unwrap());
        conn.get_ref().set_nodelay(true).unwrap();
        let mut cursor = "0".to_owned();
        let mut seen = HashSet::new();
        for _ in 0..512 {
            let current = cursor.clone();
            let (c, page) = smol::block_on(budget::admitted(
                "pages",
                9000,
                1,
                |count| {
                    let mut conn = &mut conn;
                    async move {
                        assert!(count <= 500);
                        conn.get_mut()
                            .write_all(format!("SCAN {current} MATCH order:* COUNT {count}\r\n").as_bytes())
                            .unwrap();
                        let mut line = String::new();
                        conn.read_line(&mut line).unwrap();
                        assert_eq!(line, "*2\r\n");
                        let c = bulk(&mut conn);
                        line.clear();
                        conn.read_line(&mut line).unwrap();
                        let n = line.strip_prefix('*').unwrap().trim().parse::<usize>().unwrap();
                        Ok::<_, ()>((c, (0..n).map(|_| bulk(&mut conn)).collect::<Vec<_>>()))
                    }
                },
                |(_, p)| p.len(),
            ))
            .unwrap();
            seen.extend(page);
            cursor = c;
            if cursor == "0" {
                break;
            }
        }
        assert_eq!(cursor, "0");
        assert!(budget::policy("pages").rounds > 1);
        assert_eq!(seen.len(), 10000);
        assert!((1..=10000).all(|i| seen.contains(&format!("order:{i}"))));
    }
    #[test]
    #[ignore = "isolated three-master cluster fixture"]
    fn cluster_budget_and_slot_attribution() {
        use std::collections::HashSet;
        let ports = std::env::var("TINYBADIS_CLUSTER_PORTS")
            .unwrap()
            .split(',')
            .map(|p| p.parse::<u16>().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ports.len(), 3);
        let (seen, fanout) = smol::block_on(budget::admitted(
            "shards",
            5000,
            ports.len(),
            |count| async move {
                assert_eq!(count, 166);
                let mut seen = HashSet::new();
                for port in &ports {
                    let mut conn = BufReader::new(TcpStream::connect(("127.0.0.1", *port)).unwrap());
                    conn.get_mut()
                        .write_all(format!("SCAN 0 COUNT {count}\r\n").as_bytes())
                        .unwrap();
                    let mut line = String::new();
                    conn.read_line(&mut line).unwrap();
                    assert_eq!(line, "*2\r\n");
                    assert_eq!(bulk(&mut conn), "0");
                    line.clear();
                    conn.read_line(&mut line).unwrap();
                    let n = line.strip_prefix('*').unwrap().trim().parse::<usize>().unwrap();
                    assert!(n > 0);
                    let keys = (0..n).map(|_| bulk(&mut conn)).collect::<Vec<_>>();
                    for key in keys {
                        conn.get_mut()
                            .write_all(format!("CLUSTER KEYSLOT {key}\r\n").as_bytes())
                            .unwrap();
                        line.clear();
                        conn.read_line(&mut line).unwrap();
                        let slot = line.strip_prefix(':').unwrap().trim().parse::<u16>().unwrap();
                        let mut s = insights::Scan::default();
                        s.add(&key, 128, -1, ":", 0);
                        assert_eq!(s.slots.get(&slot), Some(&128));
                        assert!(seen.insert(key));
                    }
                }
                Ok::<_, ()>((seen, ports.len()))
            },
            |(seen, _)| seen.len(),
        ))
        .unwrap();
        assert_eq!((seen.len(), fanout), (36, 3));
        assert_eq!(budget::policy("shards").returned, 36);
    }
    #[test]
    fn comparable_samples() {
        let mut a = insights::Scan::default();
        a.ratio = 0.5;
        let mut b = insights::Scan::default();
        b.ratio = 1.;
        a.add("order:1", 1 << 20, -1, ":", 0);
        b.add("order:2", 3 << 20, 300, ":", 0);
        assert_eq!(b.growth(&a), vec![("order".to_string(), 1.)]);
    }
}

#[test]
fn failed_scan_reduces_budget() {
    smol::block_on(async {
        let result = budget::admitted("failed", 5000, 1, |_| async { Err::<(), _>("timeout") }, |_| 1).await;
        assert!(result.is_err());
        let p = budget::policy("failed");
        assert_eq!(p.limits(), (25, 1000));
        assert_eq!(p.page_rounds(), 1);
        assert_eq!(p.returned, 0);
        assert_eq!(budget::policy("fresh").limits(), (500, 40));
    });
}

#[test]
fn stale_client_sample_and_node_isolation() {
    let mut old = insights::Clients::default();
    old.at = 1;
    old.ingest("a", "id=1 name=cart tot-cmds=10 tot-net-out=100");
    let mut next = insights::Clients::default();
    next.at = 302;
    next.ingest("a", "id=1 name=cart tot-cmds=14 tot-net-out=102");
    next.ingest("b", "id=1 name=cart tot-cmds=99 tot-net-out=102");
    next.compare(&old);
    assert_eq!(next.apps["cart"].matched, 0);
    next.at = 11;
    next.compare(&old);
    assert_eq!(next.apps["cart"].matched, 1);
    assert_eq!(next.apps["cart"].commands, 4);
}

#[test]
fn high_cardinality_and_missing_keys() {
    let mut scan = insights::Scan::default();
    for i in 0..10000 {
        scan.add(&format!("tenant-{i}:value"), 16, 600, ":", 0);
    }
    scan.add("deleted:x", 128, -2, ":", 0);
    assert_eq!(scan.total.keys, 10000);
    assert_eq!(scan.groups.len(), 1025);
    assert_eq!(scan.jitter.values().sum::<u64>(), 10000);
    assert!(scan.jitter.values().max() < scan.expiry.values().max());
}
