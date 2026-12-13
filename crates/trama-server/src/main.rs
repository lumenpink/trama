//! Binário do servidor: `TRAMA_DB` aponta o banco, `TRAMA_BIND` o endereço
//! (padrão `127.0.0.1:3000`). Argumentos `--db` e `--bind` têm precedência.

use std::net::SocketAddr;
use std::path::PathBuf;

use trama_server::router;
use trama_storage_sqlite::SqliteStore;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut db = std::env::var("TRAMA_DB").map(PathBuf::from).ok();
    let mut bind = std::env::var("TRAMA_BIND").unwrap_or_else(|_| "127.0.0.1:3000".to_string());
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--db" => db = iter.next().map(PathBuf::from),
            "--bind" => {
                if let Some(value) = iter.next() {
                    bind = value.clone();
                }
            }
            other => return Err(format!("argumento desconhecido: {other}").into()),
        }
    }
    let db = db.ok_or("defina TRAMA_DB ou passe --db <caminho>")?;
    let store = SqliteStore::open(&db)?;
    let addr: SocketAddr = bind.parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!(
        "trama-server ouvindo em http://{addr} (banco: {})",
        db.display()
    );
    axum::serve(listener, router(store))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
