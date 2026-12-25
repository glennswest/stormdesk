//! SESS-003: the session's environment for the programs that the message bus starts.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::time::Duration;

/// How long the bus may take.
const PATIENCE: Duration = Duration::from_secs(5);

/// Give `env` to the bus at `address`.
pub fn share(address: &str, env: &[(OsString, OsString)]) -> io::Result<()> {
    let env: HashMap<&str, &str> = env
        .iter()
        .filter_map(|(k, v)| Some((k.to_str()?, v.to_str()?)))
        .collect();
    let call = async {
        let conn = zbus::connection::Builder::address(address)?.build().await?;
        conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "UpdateActivationEnvironment",
            &env,
        )
        .await
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async { tokio::time::timeout(PATIENCE, call).await })?
        .map(|_| ())
        .map_err(io::Error::other)
}
