//! Laços de fundo multi-tenant (#53, SPEC-022, ADR-007): a
//! passagem periódica das filas iterando os tenants do
//! condomínio, um de cada vez.
//!
//! As filas — verificação de webmention de entrada, retry de
//! saída e entrega ActivityPub — já vivem no banco de cada
//! tenant, com claim/lease e retry próprios (processadores
//! `process_due` e `process_ap_due`, sem mudança). Este módulo é
//! só a iteração sobre elas: nenhuma fila nova, nenhum
//! escalonador, nenhum pool, nenhum paralelismo (ADR-007,
//! decisão 7). Quem chama é o laço de 30s do `main`; quem é de
//! um tenant só nem passa por aqui — o caminho histórico segue
//! intocado.

use trama_identity::ApSigner;
use trama_storage_sqlite::SqliteStore;

use crate::ap_delivery::{process_ap_due, ApOutcome};
use crate::fetch::GuardedFetcher;
use crate::webmention::{process_due, Outcome};

/// As partes de um tenant que o laço periódico consome: o
/// domínio (para nomear logs e falhas), o banco dele (onde as
/// filas vivem) e o assinador AP carregado dos segredos dele,
/// quando há — sem assinador, a entrega daquele tenant espera,
/// como sempre.
#[derive(Clone)]
pub struct TenantQueues {
    /// O domínio do tenant.
    pub domain: String,
    /// O banco do tenant.
    pub store: SqliteStore,
    /// A chave de assinatura AP do tenant, se carregada.
    pub signer: Option<ApSigner>,
}

/// A passagem do laço por um tenant: os desfechos por item das
/// duas filas dele, nos mesmos termos que os processadores já
/// devolvem para o caminho de um tenant só.
#[derive(Debug)]
pub struct TenantPass {
    /// O domínio do tenant processado.
    pub domain: String,
    /// Desfechos da fila de webmention (entrada e saída).
    pub webmention: Vec<(String, Outcome)>,
    /// Desfechos da fila de entrega ActivityPub (vazia quando o
    /// tenant não tem assinador: a entrega espera a chave).
    pub activitypub: Vec<(String, ApOutcome)>,
}

/// A passagem que não aconteceu: a fila do tenant não respondeu
/// à consulta de saúde. Carrega o domínio e o motivo — é o
/// registro que o laço imprime, e a iteração segue para o
/// próximo tenant no mesmo ciclo.
#[derive(Debug)]
pub struct TenantFailure {
    /// O domínio do tenant cuja fila falhou.
    pub domain: String,
    /// O motivo da falha, como o storage o nomeou.
    pub error: String,
}

/// Um ciclo do laço periódico por **todos** os tenants, um de
/// cada vez, na ordem dada: devolve um resultado por tenant, na
/// mesma ordem. Falha de um tenant é um `Err` no lugar dele —
/// nunca interrompe o ciclo dos demais.
pub async fn process_queues_cycle(
    tenants: &[TenantQueues],
    fetcher: &GuardedFetcher,
    now: &str,
    now_unix: i64,
) -> Vec<Result<TenantPass, TenantFailure>> {
    let mut results = Vec::with_capacity(tenants.len());
    for tenant in tenants {
        results.push(process_tenant(tenant, fetcher, now, now_unix).await);
    }
    results
}

/// A passagem por um tenant só: primeiro a saúde da fila, depois
/// os processadores de sempre, com os mesmos donos de claim do
/// laço histórico (`webmention-worker`, `ap-worker`).
async fn process_tenant(
    tenant: &TenantQueues,
    fetcher: &GuardedFetcher,
    now: &str,
    now_unix: i64,
) -> Result<TenantPass, TenantFailure> {
    // Os processadores devolvem desfechos por item, não Result:
    // um erro de claim dentro deles vira passagem vazia, em
    // silêncio. No condomínio isso esconderia uma fila quebrada
    // para sempre — então a passagem abre com a consulta de
    // saúde que a página do painel já usa (`queue_counts`):
    // falhou, a falha ganha nome e domínio aqui, e o ciclo segue.
    if let Err(error) = tenant.store.queue_counts() {
        return Err(TenantFailure {
            domain: tenant.domain.clone(),
            error: error.to_string(),
        });
    }
    let webmention = process_due(&tenant.store, fetcher, now, now_unix, "webmention-worker").await;
    let activitypub = match &tenant.signer {
        Some(signer) => {
            process_ap_due(
                &tenant.store,
                fetcher,
                Some(signer),
                now,
                now_unix,
                "ap-worker",
            )
            .await
        }
        None => Vec::new(),
    };
    Ok(TenantPass {
        domain: tenant.domain.clone(),
        webmention,
        activitypub,
    })
}
