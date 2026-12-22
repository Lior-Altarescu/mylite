// Workers can interrupt an active CPU-bound statement before the owner
// dequeues KILL. The owner handles waiting commands and connection cleanup.
use super::*;
use std::sync::{atomic::AtomicBool, Arc, LazyLock, Mutex};
struct Slot {
    node: usize,
    owner: String,
    admin: bool,
    flag: Arc<AtomicBool>,
}
static LIVE: LazyLock<Mutex<HashMap<u32, Slot>>> = LazyLock::new(Default::default);
pub fn register(id: u32, c: &Client) {
    LIVE.lock().unwrap().insert(
        id,
        Slot {
            node: c.node,
            owner: c.db.identity_for_wire(),
            admin: c.db.is_admin(),
            flag: c.cancel.clone(),
        },
    );
}
pub fn remove(id: u32) {
    LIVE.lock().unwrap().remove(&id);
}
pub fn signal(from: u32, body: &[u8]) {
    let Some(Ok((_, id))) = batch::kill(body) else {
        return;
    };
    let live = LIVE.lock().unwrap();
    if let (Some(me), Some(target)) = (live.get(&from), live.get(&id)) {
        if me.node == target.node && (me.admin || me.owner == target.owner) {
            target.flag.store(true, Ordering::Release)
        }
    }
}
