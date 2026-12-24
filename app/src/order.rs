//! Where the order of the repositories and of their worktrees is kept: a file
//! beside the recent repositories, so on this machine and in no repository.
//!
//! Best effort, like [`crate::projects`]: a missing file is no order chosen,
//! and a failed write is dropped.

use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use gitten_core::order::Orders;

/// Beside [`crate::projects::path`] whichever file that is, so a headless run
/// never writes to the real one.
pub fn path() -> PathBuf {
    let mut file = crate::projects::path().into_os_string();
    file.push("-order");
    file.into()
}

pub fn load() -> Orders {
    std::fs::read(path()).map_or_else(|_| Orders::default(), |raw| Orders::parse(&raw))
}

/// Makes `change` to the file as it is now, since another window may have
/// written to it, and returns what it holds then.
pub fn edit(change: impl FnOnce(&mut Orders)) -> Orders {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut orders = load();
    change(&mut orders);
    let file = path();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, orders.to_bytes());
    orders
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::{env_lock, EnvOverride};
    use gitten_core::order::Sort;

    #[test]
    fn an_order_is_read_back_and_an_edit_keeps_the_rest() {
        let _guard = env_lock();
        let name = format!("gitten-order-{}", std::process::id());
        let _override = EnvOverride::set(&std::env::temp_dir().join(name));
        let _ = std::fs::remove_file(path());
        assert_eq!(load(), Orders::default());

        edit(|o| o.projects.sort = Sort::Name);
        edit(|o| {
            let order = o.worktrees_mut(b"/repo");
            order.sort = Sort::Manual;
            order.manual = vec![b"/repo-wt/b".to_vec(), b"/repo-wt/a".to_vec()];
        });
        let kept = load();
        let _ = std::fs::remove_file(path());
        assert_eq!(kept.projects.sort, Sort::Name);
        let order = kept.worktrees(b"/repo").unwrap();
        assert_eq!(order.sort, Sort::Manual);
        assert_eq!(order.manual, [&b"/repo-wt/b"[..], b"/repo-wt/a"]);
    }
}
