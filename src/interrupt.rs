// Scoped to one synchronous command on the wire owner. Embedded callers
// use the default empty scope and require no timer or background thread.
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::{
        cell::RefCell,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::{Duration, Instant},
    };
    struct Active {
        flag: Arc<AtomicBool>,
        started: Instant,
        limit: Option<Duration>,
    }
    thread_local! {static CURRENT:RefCell<Option<Active>>=const{RefCell::new(None)};}
    pub struct Scope(Option<Active>);
    impl Drop for Scope {
        fn drop(&mut self) {
            CURRENT.replace(self.0.take());
        }
    }
    pub fn begin(flag: Arc<AtomicBool>) -> Scope {
        Scope(CURRENT.replace(Some(Active {
            flag,
            started: Instant::now(),
            limit: None,
        })))
    }
    pub fn select(ms: u32) {
        if ms > 0 {
            CURRENT.with_borrow_mut(|a| {
                if let Some(a) = a {
                    a.limit = Some(Duration::from_millis(ms as u64))
                }
            })
        }
    }
    pub fn check() -> Result<(), String> {
        CURRENT.with_borrow(|active| {
            if let Some(a) = active {
                if a.flag.load(Ordering::Relaxed) {
                    return Err("1317 70100 Query execution was interrupted".into());
                }
                if a.limit.is_some_and(|d| a.started.elapsed() >= d) {
                    return Err("3024 HY000 Maximum statement execution time exceeded".into());
                }
            }
            Ok(())
        })
    }
}
#[cfg(not(target_arch = "wasm32"))]
pub use native::*;
#[cfg(target_arch = "wasm32")]
pub fn check() -> Result<(), String> {
    Ok(())
}
#[cfg(target_arch = "wasm32")]
pub fn select(_: u32) {}
