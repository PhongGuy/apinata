//! `Executor::network`: the settings a shell hands to `load_hosts`.

use apinata_core::{ExecOptions, Executor, NetworkSettings};

#[test]
fn an_executor_reports_the_network_settings_it_was_built_with() {
    let settings = NetworkSettings::new().force_no_proxy(true);
    let exec = Executor::new(ExecOptions::new().network(settings)).expect("executor");
    assert!(exec.network().force_no_proxy);
    assert!(
        !Executor::new(ExecOptions::new())
            .expect("executor")
            .network()
            .force_no_proxy
    );
}
