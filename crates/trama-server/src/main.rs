//! Binário do servidor: `TRAMA_DB` aponta o banco, `TRAMA_BIND` o endereço
//! (padrão `127.0.0.1:3000`). Argumentos `--db` e `--bind` têm precedência.
//!
//! Gatilhos de webmention enquanto o compositor (#11) não existe:
//!
//! - `--send-webmentions <slug>`: enfileira a saída da entrada e processa a
//!   fila uma vez, imprimindo o resultado por item.
//! - `--process-webmentions`: processa os itens vencidos da fila uma vez.
//!
//! No modo servidor, um worker em background processa a fila a cada 30s
//! (retry com backoff, verificação de menção recebida).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use trama_server::{enqueue_outbound, process_due, router, GuardedFetcher};
use trama_storage_sqlite::SqliteStore;

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut db = std::env::var("TRAMA_DB").map(PathBuf::from).ok();
    let mut bind = std::env::var("TRAMA_BIND").unwrap_or_else(|_| "127.0.0.1:3000".to_string());
    let mut send_slug: Option<String> = None;
    let mut process_once = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--db" => db = iter.next().map(PathBuf::from),
            "--bind" => {
                if let Some(value) = iter.next() {
                    bind = value.clone();
                }
            }
            "--send-webmentions" => {
                send_slug = iter.next().cloned();
                if send_slug.is_none() {
                    return Err("--send-webmentions pede o slug da entrada".into());
                }
            }
            "--process-webmentions" => process_once = true,
            other => return Err(format!("argumento desconhecido: {other}").into()),
        }
    }
    let db = db.ok_or("defina TRAMA_DB ou passe --db <caminho>")?;
    let store = SqliteStore::open(&db)?;
    let fetcher = GuardedFetcher::new();

    if let Some(slug) = send_slug {
        let entry = store
            .entry_by_slug(&slug)?
            .ok_or_else(|| format!("entrada não encontrada: {slug}"))?;
        let now = trama_storage_sqlite::now_rfc3339();
        let ids = enqueue_outbound(&store, &entry, &now)?;
        println!("{} webmention(s) enfileirada(s) para {slug}", ids.len());
        process_once = true;
    }
    if process_once {
        let now = trama_storage_sqlite::now_rfc3339();
        let outcomes = process_due(&store, &fetcher, &now, now_unix(), "cli").await;
        for (id, outcome) in &outcomes {
            println!("{id}: {outcome:?}");
        }
        if outcomes.is_empty() {
            println!("fila sem itens vencidos");
        }
        return Ok(());
    }

    // Worker da fila: verificação de webmention e retry de saída.
    {
        let store = store.clone();
        let fetcher = fetcher.clone();
        tokio::spawn(async move {
            loop {
                let now = trama_storage_sqlite::now_rfc3339();
                process_due(&store, &fetcher, &now, now_unix(), "webmention-worker").await;
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
    }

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
