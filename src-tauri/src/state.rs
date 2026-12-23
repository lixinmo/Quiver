use crate::auto_refresh::AutoRefreshHandle;
use crate::cli::agy_tx::AgyTxCoordinator;
use crate::platform::PlatformAdapter;
use crate::renewal::RenewalHandle;
use crate::vault::VaultStore;
use crate::wake::WakeHandle;
use std::sync::Arc;

pub struct AppState {
    pub platform: Arc<dyn PlatformAdapter>,
    pub vault: Arc<VaultStore>,
    pub agy_tx: Arc<AgyTxCoordinator>,
    pub renewal: RenewalHandle,
    pub wake: WakeHandle,
    pub auto_refresh: AutoRefreshHandle,
}
