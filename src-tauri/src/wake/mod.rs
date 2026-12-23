pub mod engine;
pub mod sandbox;
pub mod scheduler;
pub mod types;

use crate::platform::PlatformAdapter;
use crate::renewal::RenewalHandle;
use crate::vault::VaultStore;
use std::sync::Arc;
use tauri::AppHandle;

#[derive(Clone)]
pub struct WakeHandle {
    pub ctx: engine::WakeCtx,
    pub scheduler: scheduler::WakeSchedulerHandle,
}

pub fn init(
    app: AppHandle,
    store: Arc<VaultStore>,
    platform: Arc<dyn PlatformAdapter>,
    renewal: RenewalHandle,
) -> WakeHandle {
    let coord = Arc::new(engine::WakeCoordinator::new());
    let ctx = engine::WakeCtx {
        app,
        store,
        platform,
        coord,
        renewal,
    };
    let scheduler = scheduler::spawn(ctx.clone());
    WakeHandle { ctx, scheduler }
}
