use std::time::Duration;
use zbus::{connection::Builder, Connection};

pub(in crate::selection) type Accessible = (String, zbus::OwnedObjectPath);

pub(in crate::selection) async fn connect(timeout: Duration) -> Option<Connection> {
    let session = Builder::session()
        .method_timeout(timeout)
        .build()
        .await
        .ok()?;
    let address: String = session
        .call_method(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            Some("org.a11y.Bus"),
            "GetAddress",
            &(),
        )
        .await
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    Builder::address(address.as_str())
        .method_timeout(timeout)
        .build()
        .await
        .ok()
}

pub(in crate::selection) async fn applications(
    bus: &Connection,
    pid: u32,
) -> Option<Vec<Accessible>> {
    let apps: Vec<Accessible> = bus
        .call_method(
            Some("org.a11y.atspi.Registry"),
            "/org/a11y/atspi/accessible/root",
            Some("org.a11y.atspi.Accessible"),
            "GetChildren",
            &(),
        )
        .await
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    let mut matches = Vec::new();

    for (app, path) in apps {
        let Ok(reply) = bus
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetConnectionUnixProcessID",
                &(app.as_str(),),
            )
            .await
        else {
            continue;
        };
        if reply.body().deserialize::<u32>().ok() != Some(pid) {
            continue;
        }
        matches.push((app, path));
    }
    Some(matches)
}
