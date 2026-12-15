//! Manual companion for the GPUI sync page. No production configuration or external listener.
use std::net::SocketAddr;
use tokio::net::TcpListener;
use voicex_sync_server::{api, db};

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let file = root.path().join("server.db");
    let pool = db::open_pool(
        file.to_str()
            .ok_or_else(|| anyhow::anyhow!("Invalid temporary path"))?,
    )
    .await?;
    let account = db::create_account(&pool, "VoiceX Lab", 8 << 20).await?;
    let server_id = db::ensure_server_id(&pool).await?;
    let app = api::build_app(api::AppState::new(pool.clone(), server_id));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let code = db::create_pairing_code(&pool, &account.account_id, 30).await?;
    println!("本机临时同步服务  http://{}", listener.local_addr()?);
    println!(
        "首次开启同步的单次配对码（30 分钟有效）  {}",
        code.pairing_code
    );
    println!("按 Ctrl+C 结束并删除临时服务端数据。");
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    );
    // SSE subscribers live for the whole client session. Stop accepting new
    // requests on Ctrl+C, then close SQLite before dropping this lab's runtime.
    tokio::select! {
        result = server => result?,
        result = tokio::signal::ctrl_c() => result?,
    }
    pool.close().await;
    root.close()?;
    Ok(())
}
