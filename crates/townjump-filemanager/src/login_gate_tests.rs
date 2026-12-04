use super::*;
use crate::opts::{FilemanagerOpts, config};
use rustix::net::sockopt::{set_socket_send_buffer_size, socket_send_buffer_size};
use tokio::net::TcpListener;
use townjump_jsval::JsValue;

fn cfg(safe: bool) -> Config {
    config(FilemanagerOpts {
        path: Some(JsValue::String(".".into())),
        password: Some(JsValue::String("s3cret".into())),
        safe_mode: safe,
        ..Default::default()
    })
    .expect("config")
}

async fn accepted() -> TcpStream {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (client, server) = tokio::join!(TcpStream::connect(addr), listener.accept());
    drop(client);
    server.expect("accept").0
}

#[cfg(unix)]
#[tokio::test]
async fn send_buffer_is_capped_only_in_safe_mode() {
    let plain = accepted().await;
    set_socket_send_buffer_size(&plain, 1 << 20).expect("set");
    let before = socket_send_buffer_size(&plain).expect("get");
    prepare_socket(&plain, &cfg(false));
    assert_eq!(socket_send_buffer_size(&plain).expect("get"), before);

    let safe = accepted().await;
    set_socket_send_buffer_size(&safe, 1 << 20).expect("set");
    prepare_socket(&safe, &cfg(true));
    let after = socket_send_buffer_size(&safe).expect("get");
    assert!(
        after <= 2 * SAFE_SEND_BUFFER,
        "{after} after, {before} before"
    );
}
