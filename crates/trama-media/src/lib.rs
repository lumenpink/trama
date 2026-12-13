//! Pipeline de mídia local do Trama (ticket #12, SPEC-010).
//!
//! Recebe os bytes brutos de um upload e devolve mídia gravada no
//! diretório local ao lado do banco, com nome derivado do SHA-256 do
//! conteúdo gravado — mesmo conteúdo, mesmo arquivo, dedup natural e
//! nenhum nome vindo de quem envia (sem path traversal por construção).
//!
//! O tipo é detectado da assinatura do conteúdo, nunca da extensão nem
//! do `Content-Type` declarado. Imagem (JPEG/PNG/WebP/GIF) é decodificada
//! em Rust puro (crate `image`), tem a orientação do EXIF aplicada aos
//! pixels e é **re-encodada**: a versão gravada — e portanto a servida —
//! não carrega EXIF nem metadado algum, e o original do upload não é
//! guardado. Áudio e vídeo são validados pela assinatura e guardados
//! sem transcodificar nesta fatia (metadados deles não são removidos;
//! ver SPEC-010). SVG não é aceito: é XML com script em potencial.
//!
//! Sem coleta de lixo nesta fatia: apagar uma entrada não apaga mídia,
//! porque o mesmo hash pode ser referenciado por várias entradas e não
//! há contagem de referências (política declarada na SPEC-010).

use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::{DynamicImage, GenericImageView, ImageFormat};
use sha2::{Digest, Sha256};
use trama_core::{MediaAttachment, MediaKind};

/// Teto de upload de imagem: 20 MiB.
pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
/// Teto de upload de áudio: 64 MiB.
pub const MAX_AUDIO_BYTES: usize = 64 * 1024 * 1024;
/// Teto de upload de vídeo: 256 MiB.
pub const MAX_VIDEO_BYTES: usize = 256 * 1024 * 1024;
/// Largura máxima da variante principal de imagem (só reduz).
pub const MAX_WIDTH: u32 = 1600;
/// Largura da miniatura de imagem.
pub const THUMB_WIDTH: u32 = 320;
/// Qualidade do JPEG re-encodado.
const JPEG_QUALITY: u8 = 85;

/// Limites do pipeline. `Default` são os valores da SPEC-010; o campo
/// existe para teste e para a operadora ajustar sem recompilar política
/// em outro lugar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaLimits {
    pub max_image_bytes: usize,
    pub max_audio_bytes: usize,
    pub max_video_bytes: usize,
    pub max_width: u32,
    pub thumb_width: u32,
}

impl Default for MediaLimits {
    fn default() -> Self {
        Self {
            max_image_bytes: MAX_IMAGE_BYTES,
            max_audio_bytes: MAX_AUDIO_BYTES,
            max_video_bytes: MAX_VIDEO_BYTES,
            max_width: MAX_WIDTH,
            thumb_width: THUMB_WIDTH,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("arquivo vazio")]
    Empty,
    #[error("arquivo de {kind} com {actual} bytes passa do teto de {limit} bytes")]
    TooLarge {
        kind: &'static str,
        limit: usize,
        actual: usize,
    },
    #[error("SVG não é aceito como upload de imagem nesta fatia (é XML, não bitmap)")]
    SvgNotAccepted,
    #[error("tipo de conteúdo não suportado (detectado da assinatura, não do nome)")]
    UnsupportedType,
    #[error("imagem inválida ou corrompida: {0}")]
    InvalidImage(String),
    #[error("falha de E/S na mídia local: {0}")]
    Io(#[from] std::io::Error),
}

/// Tipo detectado da assinatura do conteúdo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Detected {
    mime: &'static str,
    ext: &'static str,
    kind: MediaKind,
    image_format: Option<ImageFormat>,
}

const JPEG: Detected = Detected {
    mime: "image/jpeg",
    ext: "jpg",
    kind: MediaKind::Image,
    image_format: Some(ImageFormat::Jpeg),
};
const PNG: Detected = Detected {
    mime: "image/png",
    ext: "png",
    kind: MediaKind::Image,
    image_format: Some(ImageFormat::Png),
};
const WEBP: Detected = Detected {
    mime: "image/webp",
    ext: "webp",
    kind: MediaKind::Image,
    image_format: Some(ImageFormat::WebP),
};
const GIF: Detected = Detected {
    mime: "image/gif",
    ext: "gif",
    kind: MediaKind::Image,
    image_format: Some(ImageFormat::Gif),
};

fn sniff(bytes: &[u8]) -> Result<Detected, MediaError> {
    if bytes.is_empty() {
        return Err(MediaError::Empty);
    }
    // SVG (e XML em geral) começa com '<'; bitmap nenhum começa assim.
    // A checagem é explícita para a recusa ser declarada, não genérica.
    let head = &bytes[..bytes.len().min(1024)];
    let mut start = 0;
    if head.starts_with(&[0xEF, 0xBB, 0xBF]) {
        start = 3;
    }
    while start < head.len() && (head[start] as char).is_whitespace() {
        start += 1;
    }
    if head.get(start) == Some(&b'<') {
        let text = String::from_utf8_lossy(head).to_ascii_lowercase();
        if text.contains("<svg") {
            return Err(MediaError::SvgNotAccepted);
        }
        return Err(MediaError::UnsupportedType);
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Ok(JPEG);
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Ok(PNG);
    }
    if bytes.starts_with(b"GIF8") {
        return Ok(GIF);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" {
        match &bytes[8..12] {
            b"WEBP" => return Ok(WEBP),
            b"WAVE" => {
                return Ok(Detected {
                    mime: "audio/wav",
                    ext: "wav",
                    kind: MediaKind::Audio,
                    image_format: None,
                })
            }
            _ => {}
        }
    }
    if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Ok(Detected {
            mime: "video/webm",
            ext: "webm",
            kind: MediaKind::Video,
            image_format: None,
        });
    }
    if bytes.starts_with(b"OggS") {
        return Ok(Detected {
            mime: "audio/ogg",
            ext: "ogg",
            kind: MediaKind::Audio,
            image_format: None,
        });
    }
    if bytes.starts_with(b"fLaC") {
        return Ok(Detected {
            mime: "audio/flac",
            ext: "flac",
            kind: MediaKind::Audio,
            image_format: None,
        });
    }
    if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] & 0xE0 == 0xE0)
    {
        return Ok(Detected {
            mime: "audio/mpeg",
            ext: "mp3",
            kind: MediaKind::Audio,
            image_format: None,
        });
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand == b"M4A " || brand == b"M4B " {
            return Ok(Detected {
                mime: "audio/mp4",
                ext: "m4a",
                kind: MediaKind::Audio,
                image_format: None,
            });
        }
        return Ok(Detected {
            mime: "video/mp4",
            ext: "mp4",
            kind: MediaKind::Video,
            image_format: None,
        });
    }
    Err(MediaError::UnsupportedType)
}

/// Mídia gravada no diretório local.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMedia {
    /// SHA-256 (hex) dos bytes gravados na variante principal.
    pub sha256: String,
    /// Nome do arquivo principal: `<sha256>.<ext>`.
    pub file_name: String,
    /// Nome da miniatura (só imagem): `<sha256>-thumb.<ext>`.
    pub thumb_file_name: Option<String>,
    pub mime_type: String,
    pub kind: MediaKind,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Tamanho da variante principal gravada.
    pub size_bytes: u64,
    /// O arquivo já existia com o mesmo conteúdo: nada foi reescrito.
    pub deduplicated: bool,
}

impl StoredMedia {
    /// Caminho público estável da variante principal: `/media/<arquivo>`.
    pub fn url_path(&self) -> String {
        format!("/media/{}", self.file_name)
    }

    /// Caminho público da miniatura, quando existe.
    pub fn thumb_url_path(&self) -> Option<String> {
        self.thumb_file_name
            .as_ref()
            .map(|name| format!("/media/{name}"))
    }

    /// Monta o `MediaAttachment` do modelo genérico com a URL pública
    /// absoluta (`base_url` da operadora + caminho local).
    pub fn attachment(&self, base_url: &str, alt_text: Option<String>) -> MediaAttachment {
        MediaAttachment {
            kind: self.kind,
            url: format!("{}{}", base_url.trim_end_matches('/'), self.url_path()),
            mime_type: self.mime_type.clone(),
            alt_text,
            width: self.width,
            height: self.height,
            duration_secs: None,
            sha256: Some(self.sha256.clone()),
            blurhash: None,
        }
    }
}

/// Armazém local de mídia: um diretório, arquivos nomeados por hash.
#[derive(Debug, Clone)]
pub struct MediaStore {
    root: PathBuf,
    limits: MediaLimits,
}

impl MediaStore {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self::with_limits(root, MediaLimits::default())
    }

    pub fn with_limits(root: impl AsRef<Path>, limits: MediaLimits) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
            limits,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn limits(&self) -> MediaLimits {
        self.limits
    }

    /// Processa e grava um upload. O nome original do arquivo, se o
    /// chamador tiver um, é ignorado por completo: tipo, nome e
    /// variantes nascem só do conteúdo.
    pub fn store(&self, bytes: &[u8]) -> Result<StoredMedia, MediaError> {
        let detected = sniff(bytes)?;
        let (limit, kind_name) = match detected.kind {
            MediaKind::Image => (self.limits.max_image_bytes, "imagem"),
            MediaKind::Audio => (self.limits.max_audio_bytes, "áudio"),
            _ => (self.limits.max_video_bytes, "vídeo"),
        };
        if bytes.len() > limit {
            return Err(MediaError::TooLarge {
                kind: kind_name,
                limit,
                actual: bytes.len(),
            });
        }
        std::fs::create_dir_all(&self.root)?;
        match detected.image_format {
            Some(format) => self.store_image(bytes, detected, format),
            None => {
                // Áudio/vídeo: guarda o original validado, sem
                // transcodificar (SPEC-010). Hash sobre o original.
                let sha = sha256_hex(bytes);
                let file_name = format!("{sha}.{}", detected.ext);
                let deduplicated = self.write_atomic(&file_name, bytes)?;
                Ok(StoredMedia {
                    sha256: sha,
                    file_name,
                    thumb_file_name: None,
                    mime_type: detected.mime.to_string(),
                    kind: detected.kind,
                    width: None,
                    height: None,
                    size_bytes: bytes.len() as u64,
                    deduplicated,
                })
            }
        }
    }

    fn store_image(
        &self,
        bytes: &[u8],
        detected: Detected,
        format: ImageFormat,
    ) -> Result<StoredMedia, MediaError> {
        let orientation = read_orientation(bytes);
        let processed = if format == ImageFormat::Gif {
            process_gif(bytes, self.limits)?
        } else {
            let img = image::load_from_memory_with_format(bytes, format)
                .map_err(|error| MediaError::InvalidImage(error.to_string()))?;
            let img = apply_orientation(img, orientation);
            let (width, height) = img.dimensions();
            let full = resize_max(&img, self.limits.max_width);
            let full_bytes = encode(&full, format)?;
            let thumb = resize_max(&img, self.limits.thumb_width);
            let thumb_bytes = encode(&thumb, format)?;
            ProcessedImage {
                full: full_bytes,
                thumb: thumb_bytes,
                thumb_ext: detected.ext,
                width,
                height,
            }
        };
        let ProcessedImage {
            full: full_bytes,
            thumb: thumb_bytes,
            thumb_ext,
            width,
            height,
        } = processed;
        // Hash sobre os bytes gravados (já sem EXIF): o mesmo conteúdo
        // processado dedup mesmo vindo de originais com metadados
        // diferentes.
        let sha = sha256_hex(&full_bytes);
        let file_name = format!("{sha}.{}", detected.ext);
        let thumb_name = format!("{sha}-thumb.{thumb_ext}");
        let deduplicated = self.write_atomic(&file_name, &full_bytes)?;
        self.write_atomic(&thumb_name, &thumb_bytes)?;
        Ok(StoredMedia {
            sha256: sha,
            file_name,
            thumb_file_name: Some(thumb_name),
            mime_type: detected.mime.to_string(),
            kind: MediaKind::Image,
            width: Some(width),
            height: Some(height),
            size_bytes: full_bytes.len() as u64,
            deduplicated,
        })
    }

    /// Resolve um nome de arquivo público para (caminho, content-type).
    /// Aceita só o padrão estrito `<64 hex>[-thumb].<ext conhecida>` —
    /// qualquer outra coisa (barra, `..`, `%`, extensão fora da lista)
    /// é `None`, e o servidor responde 404 sem tocar em outro caminho.
    pub fn resolve(&self, file_name: &str) -> Option<(PathBuf, &'static str)> {
        let (stem, ext) = file_name.rsplit_once('.')?;
        let mime = match ext {
            "jpg" => "image/jpeg",
            "png" => "image/png",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "mp3" => "audio/mpeg",
            "ogg" => "audio/ogg",
            "wav" => "audio/wav",
            "flac" => "audio/flac",
            "m4a" => "audio/mp4",
            "mp4" => "video/mp4",
            "webm" => "video/webm",
            _ => return None,
        };
        let hash = stem.strip_suffix("-thumb").unwrap_or(stem);
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return None;
        }
        let path = self.root.join(file_name);
        path.is_file().then_some((path, mime))
    }

    /// Descreve um arquivo já gravado pelo nome público: reconstrói o
    /// `StoredMedia` (hash do nome, tamanho do arquivo, dimensões da
    /// imagem, miniatura quando existe). É como o compositor enriquece
    /// o `MediaAttachment` de uma URL `/media/...` já enviada.
    pub fn describe(&self, file_name: &str) -> Option<StoredMedia> {
        let (path, mime) = self.resolve(file_name)?;
        let size_bytes = std::fs::metadata(&path).ok()?.len();
        let stem = file_name.rsplit_once('.')?.0;
        let hash = stem.strip_suffix("-thumb").unwrap_or(stem).to_string();
        let kind = if mime.starts_with("image/") {
            MediaKind::Image
        } else if mime.starts_with("audio/") {
            MediaKind::Audio
        } else {
            MediaKind::Video
        };
        let (width, height) = if kind == MediaKind::Image {
            image::image_dimensions(&path)
                .map(|(w, h)| (Some(w), Some(h)))
                .unwrap_or((None, None))
        } else {
            (None, None)
        };
        let thumb_file_name = if kind == MediaKind::Image && !stem.ends_with("-thumb") {
            let ext = file_name.rsplit_once('.')?.1;
            [format!("{hash}-thumb.{ext}"), format!("{hash}-thumb.png")]
                .into_iter()
                .find(|candidate| self.root.join(candidate).is_file())
        } else {
            None
        };
        Some(StoredMedia {
            sha256: hash,
            file_name: file_name.to_string(),
            thumb_file_name,
            mime_type: mime.to_string(),
            kind,
            width,
            height,
            size_bytes,
            deduplicated: true,
        })
    }

    /// Escrita atômica (temporário no mesmo diretório + rename).
    /// Devolve `true` se o arquivo já existia — mesmo nome é mesmo
    /// conteúdo por construção (o nome é o hash), então não reescreve.
    fn write_atomic(&self, file_name: &str, bytes: &[u8]) -> Result<bool, MediaError> {
        let target = self.root.join(file_name);
        if target.is_file() {
            return Ok(true);
        }
        let tmp = self
            .root
            .join(format!(".{file_name}.tmp-{}", std::process::id()));
        std::fs::write(&tmp, bytes)?;
        match std::fs::rename(&tmp, &target) {
            Ok(()) => Ok(false),
            Err(error) => {
                let _ = std::fs::remove_file(&tmp);
                // Corrida com outro processo gravando o mesmo hash:
                // o arquivo aparecer é dedup, não erro.
                if target.is_file() {
                    Ok(true)
                } else {
                    Err(error.into())
                }
            }
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Orientação do EXIF (tag 0x0112), lida do original antes de ele ser
/// descartado. Sem EXIF legível, 1 (normal).
fn read_orientation(bytes: &[u8]) -> u16 {
    let mut cursor = Cursor::new(bytes);
    let Ok(exif) = exif::Reader::new().read_from_container(&mut cursor) else {
        return 1;
    };
    exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|field| field.value.get_uint(0))
        .map(|value| value as u16)
        .unwrap_or(1)
}

/// Aplica a orientação do EXIF aos pixels (tabela da SPEC-010: o valor
/// descreve como a cena foi gravada; aqui ela volta ao normal).
fn apply_orientation(img: DynamicImage, orientation: u16) -> DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

/// Reduz para no máximo `max_width` de largura, preservando a proporção.
/// Nunca amplia: imagem menor fica como está.
fn resize_max(img: &DynamicImage, max_width: u32) -> DynamicImage {
    let (width, height) = img.dimensions();
    if width <= max_width {
        return img.clone();
    }
    let new_height = ((height as u64 * max_width as u64) / width as u64).max(1) as u32;
    img.resize(max_width, new_height, image::imageops::FilterType::Lanczos3)
}

fn encode(img: &DynamicImage, format: ImageFormat) -> Result<Vec<u8>, MediaError> {
    let mut buf = Vec::new();
    let result = match format {
        ImageFormat::Jpeg => {
            let encoder =
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, JPEG_QUALITY);
            img.write_with_encoder(encoder)
        }
        ImageFormat::Png => {
            let encoder = image::codecs::png::PngEncoder::new(&mut buf);
            img.write_with_encoder(encoder)
        }
        ImageFormat::WebP => {
            let encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut buf);
            img.write_with_encoder(encoder)
        }
        ImageFormat::Gif => {
            let encoder = image::codecs::gif::GifEncoder::new(&mut buf);
            img.write_with_encoder(encoder)
        }
        _ => img.write_to(&mut Cursor::new(&mut buf), format),
    };
    result.map_err(|error| MediaError::InvalidImage(error.to_string()))?;
    Ok(buf)
}

/// Imagem processada: bytes da variante principal e da miniatura,
/// extensão da miniatura e dimensões originais (pós-orientação).
struct ProcessedImage {
    full: Vec<u8>,
    thumb: Vec<u8>,
    thumb_ext: &'static str,
    width: u32,
    height: u32,
}

/// GIF: animado é re-encodado quadro a quadro (o que também tira os
/// metadados); estático cai no caminho comum. Miniatura é PNG do
/// primeiro quadro. Orientação de EXIF não se aplica a GIF (SPEC-010).
fn process_gif(bytes: &[u8], limits: MediaLimits) -> Result<ProcessedImage, MediaError> {
    use image::AnimationDecoder as _;

    let invalid = |error: image::ImageError| MediaError::InvalidImage(error.to_string());
    let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).map_err(invalid)?;
    let frames = decoder.into_frames().collect_frames().map_err(invalid)?;
    if frames.len() <= 1 {
        let img = image::load_from_memory_with_format(bytes, ImageFormat::Gif).map_err(invalid)?;
        let (width, height) = img.dimensions();
        let full = resize_max(&img, limits.max_width);
        let full_bytes = encode(&full, ImageFormat::Gif)?;
        let thumb = resize_max(&img, limits.thumb_width);
        let thumb_bytes = encode(&thumb, ImageFormat::Gif)?;
        return Ok(ProcessedImage {
            full: full_bytes,
            thumb: thumb_bytes,
            thumb_ext: "gif",
            width,
            height,
        });
    }
    let first = frames.first().expect("mais de um quadro");
    let (width, height) = (first.buffer().width(), first.buffer().height());
    let scale = |frame: &image::Frame, max_width: u32| -> image::Frame {
        let buffer = frame.buffer();
        if buffer.width() <= max_width {
            return image::Frame::from_parts(buffer.clone(), 0, 0, frame.delay());
        }
        let new_height =
            ((buffer.height() as u64 * max_width as u64) / buffer.width() as u64).max(1) as u32;
        let resized = image::imageops::resize(
            buffer,
            max_width,
            new_height,
            image::imageops::FilterType::Lanczos3,
        );
        image::Frame::from_parts(resized, 0, 0, frame.delay())
    };
    let mut full_buf = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut full_buf);
        encoder
            .set_repeat(image::codecs::gif::Repeat::Infinite)
            .map_err(invalid)?;
        let resized: Vec<image::Frame> = frames
            .iter()
            .map(|frame| scale(frame, limits.max_width))
            .collect();
        encoder.encode_frames(resized).map_err(invalid)?;
    }
    let thumb_img = DynamicImage::ImageRgba8(first.buffer().clone());
    let thumb = resize_max(&thumb_img, limits.thumb_width);
    let thumb_bytes = encode(&thumb, ImageFormat::Png)?;
    Ok(ProcessedImage {
        full: full_buf,
        thumb: thumb_bytes,
        thumb_ext: "png",
        width,
        height,
    })
}
