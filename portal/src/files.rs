//! File chooser requests continue to GTK, unless Des has authorized one
//! matching browser file selection for the current user request.

use crate::{MAX_ANSWER, Request, wait_closed};
use async_io::{Async, Timer};
use futures_lite::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, future, io::BufReader};
use std::{
    collections::HashMap,
    env,
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{
    Connection, Proxy,
    fdo::DBusProxy,
    interface,
    message::Header,
    names::{BusName, UniqueName},
    object_server::ObjectServer,
};

const FRONTEND: &str = "org.freedesktop.portal.Desktop";
const GTK: &str = "org.freedesktop.impl.portal.desktop.gtk";
const PICKER: &str = "org.freedesktop.impl.portal.FileChooser";
type Options = HashMap<String, OwnedValue>;
type Outcome = (u32, Options);

struct Dialog {
    handle: OwnedObjectPath,
    app_id: String,
    parent: String,
    title: String,
    options: Options,
}

pub struct Files;

#[interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl Files {
    #[zbus(property)]
    fn version(&self) -> u32 {
        4
    }

    async fn open_file(
        &self,
        #[zbus(connection)] bus: &Connection,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: Options,
    ) -> Outcome {
        serve(
            bus,
            server,
            "OpenFile",
            Dialog {
                handle,
                app_id,
                parent: parent_window,
                title,
                options,
            },
            Some(header),
        )
        .await
    }

    async fn save_file(
        &self,
        #[zbus(connection)] bus: &Connection,
        #[zbus(object_server)] server: &ObjectServer,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: Options,
    ) -> Outcome {
        serve(
            bus,
            server,
            "SaveFile",
            Dialog {
                handle,
                app_id,
                parent: parent_window,
                title,
                options,
            },
            None,
        )
        .await
    }

    async fn save_files(
        &self,
        #[zbus(connection)] bus: &Connection,
        #[zbus(object_server)] server: &ObjectServer,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: Options,
    ) -> Outcome {
        serve(
            bus,
            server,
            "SaveFiles",
            Dialog {
                handle,
                app_id,
                parent: parent_window,
                title,
                options,
            },
            None,
        )
        .await
    }
}

async fn serve(
    bus: &Connection,
    server: &ObjectServer,
    method: &str,
    dialog: Dialog,
    header: Option<Header<'_>>,
) -> Outcome {
    let Dialog {
        handle,
        app_id,
        parent,
        title,
        options,
    } = dialog;
    let closed = Arc::new(AtomicBool::new(false));
    if !matches!(
        server
            .at(
                &handle,
                Request {
                    closed: closed.clone()
                }
            )
            .await,
        Ok(true)
    ) {
        return (2, HashMap::new());
    }
    let result = future::or(
        async {
            if let Some(header) = header
                && parent.starts_with("wayland:")
                && !options
                    .get("directory")
                    .and_then(|value| bool::try_from(value).ok())
                    .unwrap_or(false)
                && !options.contains_key("choices")
                && let Some(uri) = select_for_des(bus, &header, handle.as_str()).await
                && let Ok(uris) = OwnedValue::try_from(Value::from(vec![uri]))
            {
                return Ok((0, HashMap::from([("uris".into(), uris)])));
            }
            let proxy = Proxy::new(bus, GTK, crate::PATH, PICKER).await?;
            proxy
                .call::<_, _, Outcome>(method, &(&handle, app_id, parent, title, options))
                .await
        },
        async {
            let _ = wait_closed(&closed).await;
            if let Ok(proxy) =
                Proxy::new(bus, GTK, &handle, "org.freedesktop.impl.portal.Request").await
            {
                let _: zbus::Result<()> = proxy.call("Close", &()).await;
            }
            Ok((1, HashMap::new()))
        },
    )
    .await;
    let _ = server.remove::<Request, _>(&handle).await;
    if closed.load(Ordering::SeqCst) {
        (1, HashMap::new())
    } else {
        result.unwrap_or_else(|_| (2, HashMap::new()))
    }
}

fn request_sender(handle: &str) -> Option<String> {
    let (sender, _) = handle
        .strip_prefix("/org/freedesktop/portal/desktop/request/")?
        .split_once('/')?;
    let (prefix, id) = sender.split_once('_')?;
    if prefix != "1" || id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(format!(":1.{id}"))
}

async fn select_for_des(bus: &Connection, header: &Header<'_>, handle: &str) -> Option<String> {
    let socket =
        PathBuf::from(env::var_os("XDG_RUNTIME_DIR")?).join("des-ui-companion/browser-picker.sock");
    if !socket.exists() {
        return None;
    }
    let sender = request_sender(handle)?;
    let who = DBusProxy::new(bus).await.ok()?;
    let portal = who
        .get_name_owner(BusName::try_from(FRONTEND).ok()?)
        .await
        .ok()?;
    if header.sender()?.as_str() != portal.as_str() {
        return None;
    }
    let pid = who
        .get_connection_unix_process_id(BusName::Unique(UniqueName::try_from(sender).ok()?))
        .await
        .ok()?;
    future::or(
        async {
            let socket = Async::<UnixStream>::connect(socket).await.ok()?;
            (&socket)
                .write_all(format!("{pid}\n").as_bytes())
                .await
                .ok()?;
            let mut line = Vec::new();
            BufReader::new((&socket).take((MAX_ANSWER + 1) as u64))
                .read_until(b'\n', &mut line)
                .await
                .ok()?;
            let uri = std::str::from_utf8(&line).ok()?.strip_suffix('\n')?;
            if uri.len() > MAX_ANSWER
                || !uri.starts_with("file:///")
                || uri.chars().any(char::is_control)
            {
                return None;
            }
            Some(uri.to_owned())
        },
        async {
            Timer::after(Duration::from_millis(1800)).await;
            None
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_chooser_identifies_the_frontend_request_client() {
        assert_eq!(
            request_sender("/org/freedesktop/portal/desktop/request/1_25/token").as_deref(),
            Some(":1.25")
        );
        for path in [
            "/bad",
            "/org/freedesktop/portal/desktop/request/1_25",
            "/org/freedesktop/portal/desktop/request/not_25/token",
        ] {
            assert_eq!(request_sender(path), None);
        }
    }
}
