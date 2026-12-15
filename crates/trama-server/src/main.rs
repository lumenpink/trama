//! Binário do servidor: `TRAMA_DB` aponta o banco, `TRAMA_BIND` o endereço
//! (padrão `127.0.0.1:3000`). Argumentos `--db` e `--bind` têm precedência.
//!
//! Layout de tenants (#51, SPEC-020): com `TRAMA_TENANTS_DIR` (ou
//! `--tenants-dir`), os caminhos nascem da pasta de cada tenant
//! — `<raiz>/<domínio>/` com `trama.db`, `media/` e `secrets/` —
//! e todos os tenants são validados na partida, com erro nomeado.
//! Raiz de tenants não combina com `TRAMA_DB`/`TRAMA_SECRETS_DIR`
//! na mesma partida (configuração ambígua).
//!
//! Resolução por Host (#52, SPEC-021): no modo servidor com raiz
//! de tenants, o processo serve **todos** os domínios da raiz de
//! uma vez, resolvendo cada requisição pelo `Host`.
//! `TRAMA_TENANT`/`--tenant` deixa de escolher "o servido" e passa
//! a nomear só o tenant dos comandos de uma vez. O laço periódico
//! das filas itera todos os tenants, um de cada vez (#53,
//! SPEC-022), reusando as filas que já vivem no banco de cada um.
//!
//! Gatilhos de webmention enquanto o compositor (#11) não existe:
//!
//! - `--send-webmentions <slug>`: enfileira a saída da entrada e processa a
//!   fila uma vez, imprimindo o resultado por item.
//! - `--process-webmentions`: processa os itens vencidos da fila uma vez.
//!
//! ActivityPub (#9): a chave de assinatura mora no diretório de segredos
//! (`TRAMA_SECRETS_DIR` ou `--secrets-dir`, o mesmo do setup de
//! identidade). Sem ele, o servidor verifica inbox normalmente, mas a
//! entrega fica na fila esperando chave — anônima ela não sai.
//!
//! - `--deliver-ap <slug>`: monta a atividade da entrada pelo adapter,
//!   enfileira para as seguidoras aceitas e processa a entrega uma vez.
//! - `--process-ap`: processa as entregas ActivityPub vencidas uma vez.
//!
//! No modo servidor, um worker em background processa as filas a cada 30s
//! (verificação de webmention, retry de saída, entrega AP assinada).
//!
//! Mídia local (#12, SPEC-010): `TRAMA_MEDIA_DIR` ou `--media-dir` aponta
//! o diretório de mídia; o padrão é `media/` ao lado do arquivo do banco.
//! `--upload-media <arquivo> [--alt <texto>]` grava um arquivo pelo
//! pipeline (hash, tipo real, imagem sem EXIF) e imprime o resultado,
//! sem subir o servidor.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use trama_adapter_activitypub::entry_activity;
use trama_adapter_indieweb::JoajuRenderer;
use trama_identity::{ApSigner, SessionSigner};
use trama_media::MediaStore;
use trama_server::tenant::{discover_tenants, select_tenant, Tenant};
use trama_server::{
    ap_profile_of, enqueue_entry_delivery, enqueue_outbound, process_ap_due, process_due,
    process_queues_cycle, router_with_media, router_with_tenants, AdminState, GuardedFetcher,
    TenantQueues, TenantRuntime,
};
use trama_storage_sqlite::SqliteStore;

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Carrega a chave da operadora do diretório de segredos, se configurado
/// e legível. Falha vira aviso, não queda: a face pública e a verificação
/// do inbox não dependem dela.
fn load_signer(store: &SqliteStore, secrets_dir: Option<&PathBuf>) -> Option<ApSigner> {
    let secrets_dir = secrets_dir?;
    let profile = store.actor_profile().ok()??;
    let key_id = profile.ap_key_id?;
    match ApSigner::load(key_id, secrets_dir) {
        Ok(signer) => Some(signer),
        Err(error) => {
            eprintln!("aviso: entrega ActivityPub sem assinatura ({error})");
            None
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut db = std::env::var("TRAMA_DB").map(PathBuf::from).ok();
    let mut bind = std::env::var("TRAMA_BIND").unwrap_or_else(|_| "127.0.0.1:3000".to_string());
    let mut secrets_dir = std::env::var("TRAMA_SECRETS_DIR").map(PathBuf::from).ok();
    let mut media_dir = std::env::var("TRAMA_MEDIA_DIR").map(PathBuf::from).ok();
    let mut tenants_dir = std::env::var("TRAMA_TENANTS_DIR").map(PathBuf::from).ok();
    let mut tenant_name = std::env::var("TRAMA_TENANT").ok();
    let mut upload_media: Option<PathBuf> = None;
    let mut upload_alt: Option<String> = None;
    let mut send_slug: Option<String> = None;
    let mut deliver_slug: Option<String> = None;
    let mut process_once = false;
    let mut process_ap = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--db" => db = iter.next().map(PathBuf::from),
            "--bind" => {
                if let Some(value) = iter.next() {
                    bind = value.clone();
                }
            }
            "--secrets-dir" => secrets_dir = iter.next().map(PathBuf::from),
            "--media-dir" => media_dir = iter.next().map(PathBuf::from),
            "--tenants-dir" => tenants_dir = iter.next().map(PathBuf::from),
            "--tenant" => {
                tenant_name = iter.next().cloned();
                if tenant_name.is_none() {
                    return Err("--tenant pede o domínio do tenant".into());
                }
            }
            "--upload-media" => {
                upload_media = iter.next().map(PathBuf::from);
                if upload_media.is_none() {
                    return Err("--upload-media pede o caminho do arquivo".into());
                }
            }
            "--alt" => upload_alt = iter.next().cloned(),
            "--send-webmentions" => {
                send_slug = iter.next().cloned();
                if send_slug.is_none() {
                    return Err("--send-webmentions pede o slug da entrada".into());
                }
            }
            "--deliver-ap" => {
                deliver_slug = iter.next().cloned();
                if deliver_slug.is_none() {
                    return Err("--deliver-ap pede o slug da entrada".into());
                }
            }
            "--process-webmentions" => process_once = true,
            "--process-ap" => process_ap = true,
            other => return Err(format!("argumento desconhecido: {other}").into()),
        }
    }
    // Comandos de uma vez miram um tenant só (seleção da SPEC-020);
    // o modo servidor com raiz de tenants serve todos de uma vez
    // (SPEC-021) e tem caminho próprio, abaixo.
    let one_shot = upload_media.is_some()
        || send_slug.is_some()
        || deliver_slug.is_some()
        || process_once
        || process_ap;
    // De onde nascem banco, segredos e mídia: da pasta do tenant
    // escolhido, quando a raiz de tenants está configurada (SPEC-020);
    // das variáveis de sempre, no modo de um domínio só. Os dois
    // modos na mesma partida são configuração ambígua — erro
    // nomeado, nunca precedência silenciosa.
    let (db, secrets_dir) = match &tenants_dir {
        Some(root) => {
            if db.is_some() || secrets_dir.is_some() {
                return Err("configuração ambígua: TRAMA_TENANTS_DIR não combina com \
                            TRAMA_DB/--db nem TRAMA_SECRETS_DIR/--secrets-dir"
                    .into());
            }
            let tenants = discover_tenants(root).map_err(|error| error.to_string())?;
            if !one_shot {
                return serve_tenants(tenants, tenant_name.as_deref(), &bind).await;
            }
            let tenant = select_tenant(&tenants, tenant_name.as_deref())
                .map_err(|error| error.to_string())?;
            println!(
                "tenant do comando: {} ({})",
                tenant.domain(),
                tenant.root().display()
            );
            if media_dir.is_none() {
                media_dir = Some(tenant.media_dir());
            }
            (tenant.db_path(), Some(tenant.secrets_dir()))
        }
        None => {
            if tenant_name.is_some() {
                return Err("TRAMA_TENANT/--tenant exige TRAMA_TENANTS_DIR/--tenants-dir".into());
            }
            (
                db.ok_or("defina TRAMA_DB ou passe --db <caminho>")?,
                secrets_dir,
            )
        }
    };
    // Mídia ao lado do banco (ADR-006): padrão `media/` junto do arquivo
    // do banco; TRAMA_MEDIA_DIR/--media-dir sobrescreve.
    let media_dir = media_dir.unwrap_or_else(|| {
        db.parent()
            .map(|parent| parent.join("media"))
            .unwrap_or_else(|| PathBuf::from("media"))
    });
    let media = MediaStore::new(&media_dir);
    if let Some(file) = &upload_media {
        let bytes = std::fs::read(file)?;
        let stored = media.store(&bytes)?;
        println!("url: {}", stored.url_path());
        println!("arquivo: {}", stored.file_name);
        println!("tipo: {}", stored.mime_type);
        println!("sha256: {}", stored.sha256);
        if let (Some(width), Some(height)) = (stored.width, stored.height) {
            println!("dimensões: {width}x{height}");
        }
        if let Some(thumb) = stored.thumb_url_path() {
            println!("miniatura: {thumb}");
        }
        if stored.deduplicated {
            println!("dedup: conteúdo já existia, nada reescrito");
        }
        let _ = upload_alt; // alt entra no anexo ao compor, não no arquivo
        return Ok(());
    }
    let store = SqliteStore::open(&db)?;
    let fetcher = GuardedFetcher::new();
    let signer = load_signer(&store, secrets_dir.as_ref());

    if let Some(slug) = send_slug {
        let entry = store
            .entry_by_slug(&slug)?
            .ok_or_else(|| format!("entrada não encontrada: {slug}"))?;
        let now = trama_storage_sqlite::now_rfc3339();
        let ids = enqueue_outbound(&store, &entry, &now)?;
        println!("{} webmention(s) enfileirada(s) para {slug}", ids.len());
        process_once = true;
    }
    if let Some(slug) = deliver_slug {
        let entry = store
            .entry_by_slug(&slug)?
            .ok_or_else(|| format!("entrada não encontrada: {slug}"))?;
        let profile = ap_profile_of(&store)
            .ok_or("sem perfil de actor: rode o setup de identidade primeiro")?;
        let activity = entry_activity(&profile, &entry, &JoajuRenderer)?
            .ok_or_else(|| format!("entrada {slug} não federa (tipo/visibilidade)"))?;
        let now = trama_storage_sqlite::now_rfc3339();
        let ids = enqueue_entry_delivery(&store, &entry, &activity, &now)?;
        println!(
            "{} entrega(s) ActivityPub enfileirada(s) para {slug}",
            ids.len()
        );
        process_ap = true;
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
        if !process_ap {
            return Ok(());
        }
    }
    if process_ap {
        let now = trama_storage_sqlite::now_rfc3339();
        let outcomes =
            process_ap_due(&store, &fetcher, signer.as_ref(), &now, now_unix(), "cli").await;
        for (id, outcome) in &outcomes {
            println!("{id}: {outcome:?}");
        }
        if outcomes.is_empty() {
            println!("fila AP sem itens vencidos");
        }
        return Ok(());
    }

    // Workers das filas: webmention (verificação e retry) e entrega AP.
    {
        let store = store.clone();
        let fetcher = fetcher.clone();
        let signer = signer.clone();
        tokio::spawn(async move {
            loop {
                let now = trama_storage_sqlite::now_rfc3339();
                process_due(&store, &fetcher, &now, now_unix(), "webmention-worker").await;
                if let Some(signer) = &signer {
                    process_ap_due(
                        &store,
                        &fetcher,
                        Some(signer),
                        &now,
                        now_unix(),
                        "ap-worker",
                    )
                    .await;
                }
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
    }

    // Cliente web (#11): o segredo de sessão mora no mesmo diretório de
    // segredos da identidade. Sem diretório, o painel responde 503 e o
    // restante do servidor segue público como antes.
    let session = secrets_dir
        .as_ref()
        .and_then(|dir| match SessionSigner::load_or_create(dir) {
            Ok(signer) => Some(signer),
            Err(error) => {
                eprintln!("aviso: cliente web sem sessão ({error})");
                None
            }
        });

    let addr: SocketAddr = bind.parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!(
        "trama-server ouvindo em http://{addr} (banco: {})",
        db.display()
    );
    axum::serve(
        listener,
        router_with_media(
            store,
            GuardedFetcher::new(),
            true,
            signer,
            session,
            Some(media),
        ),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}

/// Modo servidor do condomínio (#52, SPEC-021): monta o runtime
/// de **todos** os tenants da raiz — banco, mídia e segredos de
/// cada pasta — e serve o registro, resolvendo por `Host`.
///
/// O laço periódico das filas itera **todos** os tenants, um de
/// cada vez (#53, SPEC-022), reusando as filas que já vivem no
/// banco de cada um — sem fila nova nem escalonador (ADR-007,
/// decisão 7). Falha na fila de um tenant é impressa com o
/// domínio dele e não impede a passagem dos demais. Os workers
/// disparados por requisição já nascem certos, porque recebem o
/// estado do tenant resolvido.
///
/// `TRAMA_TENANT`/`--tenant` não escolhe mais quem o laço
/// processa (são todos): um nome explícito segue validado na
/// partida — tenant inexistente é erro nomeado, como na seleção
/// da SPEC-020 — mas um nome válido não restringe o laço.
async fn serve_tenants(
    tenants: Vec<Tenant>,
    selected: Option<&str>,
    bind: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    if selected.is_some() {
        select_tenant(&tenants, selected).map_err(|error| error.to_string())?;
    }
    let fetcher = GuardedFetcher::new();
    let mut runtimes = Vec::with_capacity(tenants.len());
    let mut worker_queues = Vec::with_capacity(tenants.len());
    for tenant in &tenants {
        let store = tenant.open_store().map_err(|error| error.to_string())?;
        let secrets_dir = tenant.secrets_dir();
        let signer = load_signer(&store, Some(&secrets_dir));
        // Cliente web (#11): o segredo de sessão mora no diretório
        // de segredos do próprio tenant — sessão de um domínio não
        // assina no outro.
        let session = match SessionSigner::load_or_create(&secrets_dir) {
            Ok(session) => Some(session),
            Err(error) => {
                eprintln!(
                    "aviso: cliente web sem sessão em {} ({error})",
                    tenant.domain()
                );
                None
            }
        };
        worker_queues.push(TenantQueues {
            domain: tenant.domain().to_string(),
            store: store.clone(),
            signer: signer.clone(),
        });
        runtimes.push(TenantRuntime {
            domain: tenant.domain().to_string(),
            store,
            signer,
            admin: session.map(AdminState::new),
            media: Some(tenant.media_store()),
        });
    }
    // Laço periódico das filas (#53): um ciclo itera os tenants
    // em sequência; a falha de um é registrada com o domínio e o
    // ciclo dos demais segue, a cada 30s como sempre.
    {
        let fetcher = fetcher.clone();
        tokio::spawn(async move {
            loop {
                let now = trama_storage_sqlite::now_rfc3339();
                let results =
                    process_queues_cycle(&worker_queues, &fetcher, &now, now_unix()).await;
                for failure in results.iter().filter_map(|result| result.as_ref().err()) {
                    eprintln!(
                        "aviso: laço das filas não processou o tenant {} ({})",
                        failure.domain, failure.error
                    );
                }
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
    }
    let domains: Vec<&str> = tenants.iter().map(|tenant| tenant.domain()).collect();
    let addr: SocketAddr = bind.parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!(
        "trama-server ouvindo em http://{addr} (tenants: {})",
        domains.join(", ")
    );
    axum::serve(listener, router_with_tenants(runtimes, fetcher, true))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
