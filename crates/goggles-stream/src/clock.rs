//! One monotonic clock in 100 ns units for frame times, on both systems.

/// Now, in 100 ns units. Windows: QPC, the clock its capture timestamps use.
#[cfg(windows)]
pub fn now_100ns() -> i64 {
    crate::capture::qpc_100ns()
}

/// Now, in 100 ns units, from a base taken the first time it is asked.
#[cfg(not(windows))]
pub fn now_100ns() -> i64 {
    static BASE: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    (BASE.get_or_init(std::time::Instant::now).elapsed().as_nanos() / 100) as i64
}
