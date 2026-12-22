// tinybadis — a shared SCAN admission gate for each configured server.
// Holds no Redis connection and sends no telemetry of its own.
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub enum Mode {
    Quiet,
    #[default]
    Balanced,
    Fast,
}

#[derive(Debug, Copy, Clone, Default)]
pub struct Policy {
    pub mode: Mode,
    pub pressure: u8,
    pub rounds: u64,
    pub returned: u64,
    pub last_ms: u64,
}
impl Policy {
    pub fn page_rounds(self) -> usize {
        match (self.mode, self.pressure) {
            (Mode::Quiet, _) | (_, 1..) => 1,
            (Mode::Balanced, _) => 4,
            (Mode::Fast, _) => 8,
        }
    }

    pub fn limits(self) -> (u64, u64) {
        let (cap, delay) = match self.mode {
            Mode::Quiet => (100, 250),
            Mode::Balanced => (500, 40),
            Mode::Fast => (2000, 10),
        };
        match self.pressure {
            2.. => (25, 1000),
            1 => (cap.min(100), delay.max(200)),
            _ => (cap, delay),
        }
    }
    fn observe(&mut self, ms: u64, n: usize) {
        self.rounds += 1;
        self.returned += n as u64;
        self.last_ms = ms;
        self.pressure = match ms {
            100.. => 2,
            30.. => self.pressure.max(1),
            0..=14 => self.pressure.saturating_sub(1),
            _ => self.pressure,
        };
    }
}
#[derive(Default)]
struct Gate {
    state: Mutex<Policy>,
    #[cfg(not(target_family = "wasm"))]
    next: smol::lock::Mutex<Option<Instant>>,
}
static GATES: LazyLock<Mutex<HashMap<String, Arc<Gate>>>> = LazyLock::new(Default::default);
fn gate(id: &str) -> Arc<Gate> {
    GATES.lock().unwrap().entry(id.to_owned()).or_default().clone()
}
pub fn policy(id: &str) -> Policy {
    *gate(id).state.lock().unwrap()
}
pub fn set_mode(id: &str, mode: Mode) {
    gate(id).state.lock().unwrap().mode = mode;
}

#[cfg(not(target_family = "wasm"))]
pub(crate) async fn admitted<T, E, F: Future<Output = Result<T, E>>>(
    id: &str,
    requested: u64,
    masters: usize,
    run: impl FnOnce(u64) -> F,
    size: impl FnOnce(&T) -> usize,
) -> Result<T, E> {
    let gate = gate(id);
    let mut next = gate.next.lock().await;
    if let Some(deadline) = *next {
        let wait = deadline.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            smol::Timer::after(wait).await;
        }
    }
    let (cap, delay) = gate.state.lock().unwrap().limits();
    let count = requested.min(cap / masters.max(1) as u64).max(1);
    let start = Instant::now();
    // Cancellation still consumes the reserved window.
    *next = Some(start + Duration::from_millis(delay));
    let result = run(count).await;
    let mut p = gate.state.lock().unwrap();
    let ms = start.elapsed().as_millis() as u64;
    p.observe(
        if result.is_err() { ms.max(100) } else { ms },
        result.as_ref().map(size).unwrap_or_default(),
    );
    *next = Some(Instant::now() + Duration::from_millis(p.limits().1));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backoff_and_hysteresis() {
        let mut p = Policy::default();
        assert_eq!(p.limits(), (500, 40));
        assert_eq!(p.page_rounds(), 4);
        p.observe(120, 90);
        assert_eq!(p.limits(), (25, 1000));
        assert_eq!(p.page_rounds(), 1);
        p.observe(26, 1);
        assert_eq!(p.pressure, 2);
        p.observe(4, 2);
        assert_eq!(p.pressure, 1);
        p.observe(4, 0);
        assert_eq!(p.pressure, 0);
        assert_eq!(p.returned, 93);
    }
    #[test]
    fn isolation_and_fanout() {
        smol::block_on(async {
            set_mode("a", Mode::Quiet);
            let n = admitted("a", 500, 4, |n| async move { Ok::<_, ()>(n) }, |_| 1)
                .await
                .unwrap();
            assert_eq!(n, 25);
            assert_eq!(policy("b").rounds, 0);
            assert_eq!(policy("a").rounds, 1);
        });
    }
}
