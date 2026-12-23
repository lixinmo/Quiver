pub mod cc_switch;
pub mod cockpit;
pub mod local;

use crate::error::QuiverResult;
use crate::models::ImportReport;
use crate::platform::PlatformAdapter;
use crate::vault::VaultStore;

pub fn import_all(store: &VaultStore, platform: &dyn PlatformAdapter) -> QuiverResult<ImportReport> {
    let mut total = ImportReport::default();

    let local_report = local::capture_current_accounts(store, platform, None)?;
    total.merge(local_report);

    let cc_report = cc_switch::import_from_cc_switch(store, platform)?;
    total.merge(cc_report);

    let ck_report = cockpit::import_from_cockpit(store, platform)?;
    total.merge(ck_report);

    // 确保本机当前激活账号状态准确
    let _ = local::capture_current_accounts(store, platform, None);

    Ok(total)
}
