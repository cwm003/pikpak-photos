//! Local WebDAV server for trying the apps without PikPak.
//!   cargo run -p pikpak_core --example devserver -- <dir> [port]
//! Android emulator reaches it at http://10.0.2.2:<port>, iOS simulator at http://localhost:<port>.
//! Accepts any username/password.

use std::convert::Infallible;

use dav_server::{fakels::FakeLs, localfs::LocalFs, DavHandler};
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().unwrap_or_else(|| "./devdav".into());
    let port: u16 = args.next().and_then(|p| p.parse().ok()).unwrap_or(4918);
    std::fs::create_dir_all(&dir).unwrap();
    let dav = DavHandler::builder()
        .filesystem(LocalFs::new(&dir, false, false, false))
        .locksystem(FakeLs::new())
        .build_handler();
    let listener = TcpListener::bind(("0.0.0.0", port)).await.unwrap();
    println!("WebDAV serving {dir} on :{port}");
    loop {
        let (stream, peer) = listener.accept().await.unwrap();
        let dav = dav.clone();
        tokio::spawn(async move {
            let _ = http1::Builder::new()
                .serve_connection(
                    TokioIo::new(stream),
                    service_fn(move |req| {
                        let dav = dav.clone();
                        println!("{peer} {} {}", req.method(), req.uri());
                        async move { Ok::<_, Infallible>(dav.handle(req).await) }
                    }),
                )
                .await;
        });
    }
}
