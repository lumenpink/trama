//! HTTP Signatures draft-cavage (ticket #9): as peças puras de montar,
//! analisar e verificar — sem rede e sem segredo.
//!
//! O que o Fediverso real assina num POST de inbox é
//! `rsa-sha256` sobre `(request-target) host date digest`, com o digest
//! `SHA-256` do corpo exato. Quem assina pelo Trama é a identidade da
//! operadora (`trama-identity`, dona da chave privada); aqui mora só a
//! aritmética de texto/digest e a **verificação** com a chave pública do
//! ator remoto, que é pública e vem do documento do actor.
//!
//! `hs2019` é aceito como nome de algoritmo: na prática do Fediverso ele
//! quer dizer "o algoritmo da chave referenciada", e a chave do actor é
//! RSA — a verificação é RSA-SHA256 do mesmo jeito. Algoritmo nomeando
//! outra criptografia (`ed25519`, por exemplo) é recusado, não adivinhado.
//! `(created)`/`(expires)` não são suportados: quem assina com eles não
//! federa com o Mastodon atual também.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use rsa::pkcs1v15::{Signature, VerifyingKey};
use rsa::pkcs8::DecodePublicKey;
use rsa::signature::Verifier;
use rsa::RsaPublicKey;
use sha2::{Digest, Sha256};

/// Cabeçalhos que uma assinatura de POST no inbox precisa cobrir. Menos
/// que isto é assinatura decorativa: sem `digest`, o corpo é trocável;
/// sem `date`, replay é eterno.
pub const REQUIRED_POST_HEADERS: [&str; 4] = ["(request-target)", "host", "date", "digest"];

/// Valor do cabeçalho `Digest` para o corpo exato que vai no fio.
pub fn sha256_digest_header(body: &[u8]) -> String {
    format!("SHA-256={}", BASE64.encode(Sha256::digest(body)))
}

/// O cabeçalho `Digest` recebido confere com o corpo? O cabeçalho pode
/// trazer vários algoritmos separados por vírgula; basta o `SHA-256`
/// conferir — e se ele estiver presente errado, é divergência, não
/// ausência desculpável.
pub fn digest_matches(header: &str, body: &[u8]) -> bool {
    let expected = BASE64.encode(Sha256::digest(body));
    for part in header.split(',') {
        let Some((algo, value)) = part.trim().split_once('=') else {
            continue;
        };
        if algo.trim().eq_ignore_ascii_case("sha-256") {
            return value.trim() == expected;
        }
    }
    false
}

/// Cabeçalho `Signature` já destrinchado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureHeader {
    pub key_id: Option<String>,
    pub algorithm: Option<String>,
    /// Nomes de cabeçalhos assinados, em minúsculas e na ordem assinada.
    pub headers: Vec<String>,
    /// Assinatura em base64, como veio.
    pub signature: Option<String>,
}

/// Analisa `keyId="...",algorithm="rsa-sha256",headers="...",signature="..."`.
/// Vírgula dentro de aspas não separa parâmetro. Parâmetro sem aspas é
/// aceito (token solto), que é como alguns servidores antigos montam.
pub fn parse_signature_header(value: &str) -> SignatureHeader {
    let mut parsed = SignatureHeader {
        key_id: None,
        algorithm: None,
        headers: Vec::new(),
        signature: None,
    };
    for part in split_params(value) {
        let Some((name, raw)) = part.split_once('=') else {
            continue;
        };
        let raw = raw.trim();
        let unquoted = raw
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .unwrap_or(raw)
            .to_string();
        match name.trim().to_ascii_lowercase().as_str() {
            "keyid" => parsed.key_id = Some(unquoted),
            "algorithm" => parsed.algorithm = Some(unquoted.to_ascii_lowercase()),
            "headers" => {
                parsed.headers = unquoted
                    .split_whitespace()
                    .map(|name| name.to_ascii_lowercase())
                    .collect()
            }
            "signature" => parsed.signature = Some(unquoted),
            _ => {}
        }
    }
    parsed
}

fn split_params(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in value.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                current.push(c);
            }
            ',' if !quoted => {
                parts.push(std::mem::take(&mut current));
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts
}

/// Monta o cabeçalho `Signature` de saída (draft-cavage).
pub fn format_signature_header(
    key_id: &str,
    signed_headers: &[&str],
    signature_b64: &str,
) -> String {
    format!(
        "keyId=\"{key_id}\",algorithm=\"rsa-sha256\",headers=\"{}\",signature=\"{signature_b64}\"",
        signed_headers.join(" ")
    )
}

/// A string que se assina/verifica: uma linha `nome: valor` por cabeçalho
/// listado, `(request-target)` calculado do método e do caminho+query.
/// `value_of` resolve os demais pelo nome em minúsculas; nome sem valor é
/// `None` na hora — assinatura sobre cabeçalho ausente não se inventa.
pub fn build_signing_string(
    method: &str,
    path_and_query: &str,
    signed_headers: &[String],
    value_of: &impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let mut lines = Vec::with_capacity(signed_headers.len());
    for name in signed_headers {
        if name == "(request-target)" {
            lines.push(format!(
                "(request-target): {} {}",
                method.to_ascii_lowercase(),
                path_and_query
            ));
        } else if name.starts_with('(') {
            // (created)/(expires) e pseudo-cabeçalhos futuros: sem suporte
            // declarado, falhar fechado em vez de assinar texto errado.
            return None;
        } else {
            lines.push(format!("{name}: {}", value_of(name)?));
        }
    }
    Some(lines.join("\n"))
}

/// Verifica RSA PKCS#1 v1.5 + SHA-256 contra o PEM público do actor.
/// Aceita SPKI (`BEGIN PUBLIC KEY`, o que o Mastodon publica) e PKCS#1
/// (`BEGIN RSA PUBLIC KEY`, servidores antigos). Qualquer desvio — chave
/// ilegível, base64 quebrado, assinatura que não confere — é `false`:
/// para quem chama, tudo é "não verificou".
pub fn verify_rsa_sha256(public_pem: &str, payload: &[u8], signature_b64: &str) -> bool {
    let Ok(signature_bytes) = BASE64.decode(signature_b64.trim()) else {
        return false;
    };
    let Ok(signature) = Signature::try_from(signature_bytes.as_slice()) else {
        return false;
    };
    let public = RsaPublicKey::from_public_key_pem(public_pem)
        .ok()
        .or_else(|| {
            use rsa::pkcs1::DecodeRsaPublicKey;
            RsaPublicKey::from_pkcs1_pem(public_pem).ok()
        });
    let Some(public) = public else {
        return false;
    };
    VerifyingKey::<Sha256>::new(public)
        .verify(payload, &signature)
        .is_ok()
}

/// Codifica bytes em base64 padrão (a assinatura que vai no cabeçalho).
pub fn base64_encode(bytes: &[u8]) -> String {
    BASE64.encode(bytes)
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Data HTTP (IMF-fixdate, RFC 7231) de um instante Unix:
/// `Sun, 13 Dec 2026 12:00:00 GMT`.
pub fn format_http_date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    let (hour, minute, second) = (day_secs / 3600, (day_secs % 3600) / 60, day_secs % 60);
    // 1970-01-01 foi quinta-feira (índice 4 com domingo = 0).
    let weekday = WEEKDAYS[(days + 4).rem_euclid(7) as usize];
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!(
        "{weekday}, {day:02} {} {year:04} {hour:02}:{minute:02}:{second:02} GMT",
        MONTHS[(month - 1) as usize]
    )
}

/// Analisa IMF-fixdate para segundos Unix. Só o formato que o Fediverso
/// manda; formato criativo é `None`, e data inválida não ganha janela.
pub fn parse_http_date(text: &str) -> Option<i64> {
    // "Sun, 13 Dec 2026 12:00:00 GMT"
    let mut parts = text.split_whitespace();
    let _weekday = parts.next()?;
    let day: i64 = parts.next()?.parse().ok()?;
    let month_name = parts.next()?;
    let month = MONTHS.iter().position(|name| *name == month_name)? as i64 + 1;
    let year: i64 = parts.next()?.parse().ok()?;
    let time = parts.next()?;
    let mut time_parts = time.split(':');
    let hour: i64 = time_parts.next()?.parse().ok()?;
    let minute: i64 = time_parts.next()?.parse().ok()?;
    let second: i64 = time_parts.next()?.parse().ok()?;
    if parts.next().map(|zone| zone != "GMT") == Some(true) {
        return None;
    }
    if !(1..=31).contains(&day)
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    // days_from_civil de Howard Hinnant, domínio público (o mesmo cálculo
    // do storage, duplicado porque o adapter não depende dele).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::OsRng;
    use rsa::pkcs1v15::{Signature, SigningKey};
    use rsa::pkcs8::{EncodePublicKey, LineEnding};
    use rsa::signature::{SignatureEncoding as _, Signer as _};
    use rsa::RsaPrivateKey;

    #[test]
    fn data_http_round_trip() {
        // 2026-12-13 foi um domingo.
        assert_eq!(
            format_http_date(1_797_163_200),
            "Sun, 13 Dec 2026 12:00:00 GMT"
        );
        assert_eq!(
            parse_http_date("Sun, 13 Dec 2026 12:00:00 GMT"),
            Some(1_797_163_200)
        );
        assert_eq!(parse_http_date("13 Dec 2026 12:00:00"), None);
        assert_eq!(parse_http_date("Sun, 13 Xxx 2026 12:00:00 GMT"), None);
    }

    #[test]
    fn digest_confere_e_divergencia_aparece() {
        let body = br#"{"type":"Follow"}"#;
        let header = sha256_digest_header(body);
        assert!(header.starts_with("SHA-256="));
        assert!(digest_matches(&header, body));
        assert!(!digest_matches(&header, b"{}"));
        // Cabeçalho com outro algoritmo junto não esconde divergência.
        assert!(!digest_matches("SHA-512=xxxx, SHA-256=errado", body));
    }

    #[test]
    fn assinatura_round_trip_e_adulteracao() {
        let private = RsaPrivateKey::new(&mut OsRng, 2048).unwrap();
        let public_pem = rsa::RsaPublicKey::from(&private)
            .to_public_key_pem(LineEnding::LF)
            .unwrap();
        let headers = vec![
            "(request-target)".to_string(),
            "host".to_string(),
            "date".to_string(),
            "digest".to_string(),
        ];
        let body = br#"{"type":"Follow","actor":"https://remota.exemplo/users/maria"}"#;
        let digest = sha256_digest_header(body);
        let date = format_http_date(1_797_163_200);
        let values = |name: &str| match name {
            "host" => Some("lumen.pink".to_string()),
            "date" => Some(date.clone()),
            "digest" => Some(digest.clone()),
            _ => None,
        };
        let signing = build_signing_string("POST", "/ap/inbox", &headers, &values).unwrap();
        assert!(signing.starts_with("(request-target): post /ap/inbox\nhost: lumen.pink"));

        let signing_key = SigningKey::<Sha256>::new(private);
        let signature: Signature = signing_key.sign(signing.as_bytes());
        let b64 = base64_encode(&signature.to_vec());
        assert!(verify_rsa_sha256(&public_pem, signing.as_bytes(), &b64));
        // Corpo trocado muda o digest, texto assinado muda, não verifica.
        assert!(!verify_rsa_sha256(
            &public_pem,
            b"(request-target): post /ap/inbox",
            &b64
        ));
        assert!(!verify_rsa_sha256(&public_pem, signing.as_bytes(), "!!!"));
        assert!(!verify_rsa_sha256("pem lixo", signing.as_bytes(), &b64));
    }

    #[test]
    fn parse_do_cabecalho_signature() {
        let parsed = parse_signature_header(
            "keyId=\"https://remota.exemplo/users/maria#main-key\",algorithm=\"rsa-sha256\",\
             headers=\"(request-target) host date digest\",signature=\"abc,def==\"",
        );
        assert_eq!(
            parsed.key_id.as_deref(),
            Some("https://remota.exemplo/users/maria#main-key")
        );
        assert_eq!(parsed.algorithm.as_deref(), Some("rsa-sha256"));
        assert_eq!(parsed.headers.len(), 4);
        // A vírgula dentro das aspas da assinatura não vira parâmetro.
        assert_eq!(parsed.signature.as_deref(), Some("abc,def=="));
    }

    #[test]
    fn signing_string_recusa_pseudo_cabecalho_desconhecido() {
        let headers = vec!["(created)".to_string()];
        let values = |_: &str| Some("x".to_string());
        assert!(build_signing_string("post", "/ap/inbox", &headers, &values).is_none());
    }
}
