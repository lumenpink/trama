//! Pipeline de mídia local (#12, SPEC-010): EXIF fora da versão
//! gravada, dedup por hash, variantes, tipo real e traversal.

use std::io::Cursor;
use std::path::PathBuf;

use image::{DynamicImage, ImageFormat};
use trama_media::{MediaError, MediaLimits, MediaStore};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "trama-media-{}-{}-{}",
        name,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    let img = DynamicImage::new_rgb8(width, height);
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .unwrap();
    buf
}

fn jpeg_bytes(width: u32, height: u32) -> Vec<u8> {
    let img = DynamicImage::new_rgb8(width, height);
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Jpeg)
        .unwrap();
    buf
}

/// TIFF mínimo com Orientation no IFD0 e um IFD GPS com latitude —
/// o vazamento clássico de foto de celular.
fn tiff_com_exif(orientation: u16) -> Vec<u8> {
    let mut tiff = Vec::new();
    let u16le = |tiff: &mut Vec<u8>, value: u16| tiff.extend_from_slice(&value.to_le_bytes());
    let u32le = |tiff: &mut Vec<u8>, value: u32| tiff.extend_from_slice(&value.to_le_bytes());
    tiff.extend_from_slice(b"II");
    u16le(&mut tiff, 42);
    u32le(&mut tiff, 8); // IFD0 logo após o cabeçalho
                         // IFD0: 2 entradas (Orientation, ponteiro GPS), 30 bytes no total.
    let gps_ifd_offset = 8 + 2 + 2 * 12 + 4;
    let rational_offset = gps_ifd_offset + 2 + 2 * 12 + 4;
    u16le(&mut tiff, 2);
    u16le(&mut tiff, 0x0112); // Orientation
    u16le(&mut tiff, 3); // SHORT
    u32le(&mut tiff, 1);
    u16le(&mut tiff, orientation);
    u16le(&mut tiff, 0);
    u16le(&mut tiff, 0x8825); // GPS IFD pointer
    u16le(&mut tiff, 4); // LONG
    u32le(&mut tiff, 1);
    u32le(&mut tiff, gps_ifd_offset);
    u32le(&mut tiff, 0); // próximo IFD
                         // GPS IFD: GPSLatitudeRef "S" e GPSLatitude com 3 racionais.
    u16le(&mut tiff, 2);
    u16le(&mut tiff, 0x0001);
    u16le(&mut tiff, 2); // ASCII
    u32le(&mut tiff, 2);
    tiff.extend_from_slice(b"S\0\0\0");
    u16le(&mut tiff, 0x0002);
    u16le(&mut tiff, 5); // RATIONAL
    u32le(&mut tiff, 3);
    u32le(&mut tiff, rational_offset);
    u32le(&mut tiff, 0);
    for numerator in [27u32, 35u32, 0u32] {
        u32le(&mut tiff, numerator);
        u32le(&mut tiff, 1);
    }
    tiff
}

/// Insere o segmento APP1 de EXIF logo depois do SOI de um JPEG.
fn jpeg_com_exif(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    assert_eq!(&jpeg[0..2], &[0xFF, 0xD8]);
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(&tiff_com_exif(orientation));
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&payload);
    out.extend_from_slice(&jpeg[2..]);
    out
}

fn exif_fields(bytes: &[u8]) -> Vec<exif::Tag> {
    let mut cursor = Cursor::new(bytes);
    match exif::Reader::new().read_from_container(&mut cursor) {
        Ok(parsed) => parsed.fields().map(|field| field.tag).collect(),
        Err(_) => Vec::new(),
    }
}

#[test]
fn exif_com_gps_some_na_versao_gravada_e_orientacao_aplicada() {
    let store = MediaStore::new(temp_dir("exif"));
    let original = jpeg_com_exif(&jpeg_bytes(4, 2), 6);
    // A fixture tem mesmo o que queremos provar que some.
    let tags = exif_fields(&original);
    assert!(
        tags.contains(&exif::Tag::Orientation),
        "fixture sem orientação"
    );
    assert!(tags.contains(&exif::Tag::GPSLatitude), "fixture sem GPS");

    let stored = store.store(&original).unwrap();
    assert_eq!(stored.mime_type, "image/jpeg");
    // Orientação 6 gira 90°: 4x2 vira 2x4 nos pixels gravados.
    assert_eq!((stored.width, stored.height), (Some(2), Some(4)));

    let (path, mime) = store.resolve(&stored.file_name).unwrap();
    assert_eq!(mime, "image/jpeg");
    let gravado = std::fs::read(&path).unwrap();
    assert!(
        !gravado.windows(4).any(|window| window == b"Exif"),
        "versão gravada ainda carrega segmento EXIF"
    );
    let tags = exif_fields(&gravado);
    assert!(!tags.contains(&exif::Tag::GPSLatitude), "GPS vazou");
    assert!(!tags.contains(&exif::Tag::Orientation), "EXIF vazou");
    // Dimensões reais do arquivo gravado conferem com o declarado.
    let img = image::load_from_memory(&gravado).unwrap();
    assert_eq!((img.width(), img.height()), (2, 4));
    // Miniatura existe e também é JPEG sem EXIF.
    let thumb = stored.thumb_file_name.as_ref().unwrap();
    let (thumb_path, _) = store.resolve(thumb).unwrap();
    let thumb_bytes = std::fs::read(&thumb_path).unwrap();
    assert!(!thumb_bytes.windows(4).any(|window| window == b"Exif"));
}

#[test]
fn dedup_por_hash_mesmo_conteudo_mesmo_arquivo() {
    let dir = temp_dir("dedup");
    let store = MediaStore::new(&dir);
    let png = png_bytes(8, 8);
    let first = store.store(&png).unwrap();
    let second = store.store(&png).unwrap();
    assert_eq!(first.file_name, second.file_name);
    assert!(!first.deduplicated);
    assert!(second.deduplicated, "segundo upload igual devia dedupar");

    // JPEGs que só diferem no EXIF (orientação 1 = sem efeito visual)
    // processam para os mesmos bytes: dedup também.
    let plain = jpeg_bytes(6, 6);
    let with_exif = jpeg_com_exif(&plain, 1);
    let a = store.store(&plain).unwrap();
    let b = store.store(&with_exif).unwrap();
    assert_eq!(a.file_name, b.file_name);
    assert!(b.deduplicated);

    // Só os arquivos dos dois conteúdos existem (principal + miniatura).
    let count = std::fs::read_dir(&dir).unwrap().count();
    assert_eq!(count, 4);
}

#[test]
fn variantes_com_dimensoes_certas_e_sem_ampliar() {
    let limits = MediaLimits {
        max_width: 800,
        thumb_width: 200,
        ..MediaLimits::default()
    };
    let store = MediaStore::with_limits(temp_dir("variantes"), limits);
    let stored = store.store(&png_bytes(1000, 500)).unwrap();
    assert_eq!((stored.width, stored.height), (Some(1000), Some(500)));
    let (full_path, _) = store.resolve(&stored.file_name).unwrap();
    let full = image::load_from_memory(&std::fs::read(full_path).unwrap()).unwrap();
    assert_eq!((full.width(), full.height()), (800, 400));
    let (thumb_path, _) = store
        .resolve(stored.thumb_file_name.as_ref().unwrap())
        .unwrap();
    let thumb = image::load_from_memory(&std::fs::read(thumb_path).unwrap()).unwrap();
    assert_eq!((thumb.width(), thumb.height()), (200, 100));

    // Imagem menor que os tetos não é ampliada.
    let small = store.store(&png_bytes(100, 50)).unwrap();
    let (small_path, _) = store.resolve(&small.file_name).unwrap();
    let img = image::load_from_memory(&std::fs::read(small_path).unwrap()).unwrap();
    assert_eq!((img.width(), img.height()), (100, 50));
}

#[test]
fn tipo_disfarcado_ou_fora_da_lista_e_rejeitado() {
    let store = MediaStore::new(temp_dir("disfarce"));
    // Texto puro fingindo ser imagem pelo nome que o chamador desse.
    assert!(matches!(
        store.store(b"isto nao e uma imagem"),
        Err(MediaError::UnsupportedType)
    ));
    // ELF de executável.
    assert!(matches!(
        store.store(&[0x7F, b'E', b'L', b'F', 2, 1, 1, 0]),
        Err(MediaError::UnsupportedType)
    ));
    // SVG é recusado pelo motivo declarado, inclusive com XML antes.
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
    assert!(matches!(store.store(svg), Err(MediaError::SvgNotAccepted)));
    let svg_xml = b"<?xml version=\"1.0\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
    assert!(matches!(
        store.store(svg_xml),
        Err(MediaError::SvgNotAccepted)
    ));
    // Assinatura de PNG com corpo corrompido: passa no sniff, cai na
    // decodificação — nunca vira arquivo.
    let mut fake_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    fake_png.extend_from_slice(b"lixo");
    assert!(matches!(
        store.store(&fake_png),
        Err(MediaError::InvalidImage(_))
    ));
    // E JPEG de verdade é aceito pelo conteúdo, com a extensão do
    // conteúdo — o pipeline nem recebe nome de arquivo.
    let stored = store.store(&jpeg_bytes(4, 4)).unwrap();
    assert!(stored.file_name.ends_with(".jpg"));
}

#[test]
fn teto_de_tamanho_por_tipo() {
    let limits = MediaLimits {
        max_image_bytes: 10,
        ..MediaLimits::default()
    };
    let store = MediaStore::with_limits(temp_dir("teto"), limits);
    assert!(matches!(
        store.store(&png_bytes(64, 64)),
        Err(MediaError::TooLarge { .. })
    ));
}

#[test]
fn traversal_e_nome_fora_do_padrao_nao_resolvem() {
    let store = MediaStore::new(temp_dir("traversal"));
    let stored = store.store(&png_bytes(4, 4)).unwrap();
    assert!(store.resolve(&stored.file_name).is_some());
    for bad in [
        "../segredo.png",
        "..%2fsegredo.png",
        "/etc/passwd",
        "a/b.png",
        "..\\win.png",
        "zzzz.png",
        "abc-thumb.png",
        &"A".repeat(64),
    ] {
        assert!(
            store.resolve(bad).is_none(),
            "resolveu o que não devia: {bad}"
        );
    }
    let nome_com_ext_errada = format!("{}.exe", "0".repeat(64));
    assert!(store.resolve(&nome_com_ext_errada).is_none());
    // Hash bem formado de arquivo inexistente também é 404.
    let inexistente = format!("{}.png", "1".repeat(64));
    assert!(store.resolve(&inexistente).is_none());
}

#[test]
fn audio_e_guardado_sem_transcodificar() {
    let store = MediaStore::new(temp_dir("audio"));
    let mut mp3 = b"ID3".to_vec();
    mp3.extend_from_slice(&[7u8; 128]);
    let stored = store.store(&mp3).unwrap();
    assert_eq!(stored.kind, trama_core::MediaKind::Audio);
    assert_eq!(stored.mime_type, "audio/mpeg");
    assert!(stored.thumb_file_name.is_none());
    let (path, mime) = store.resolve(&stored.file_name).unwrap();
    assert_eq!(mime, "audio/mpeg");
    assert_eq!(std::fs::read(path).unwrap(), mp3, "áudio foi alterado");
}

#[test]
fn gif_animado_continua_animado_e_sem_metadados() {
    use image::AnimationDecoder as _;

    let store = MediaStore::new(temp_dir("gif"));
    // GIF de dois quadros montado com a própria crate image.
    let mut original = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut original);
        encoder
            .set_repeat(image::codecs::gif::Repeat::Infinite)
            .unwrap();
        let frame1 = image::Frame::new(image::RgbaImage::new(6, 6));
        let frame2 = image::Frame::new(image::RgbaImage::new(6, 6));
        encoder.encode_frames([frame1, frame2]).unwrap();
    }
    let stored = store.store(&original).unwrap();
    assert_eq!(stored.mime_type, "image/gif");
    assert!(stored
        .thumb_file_name
        .as_ref()
        .unwrap()
        .ends_with("-thumb.png"));
    let (path, _) = store.resolve(&stored.file_name).unwrap();
    let gravado = std::fs::read(path).unwrap();
    let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(gravado)).unwrap();
    let frames = decoder.into_frames().collect_frames().unwrap();
    assert_eq!(frames.len(), 2, "animação não sobreviveu à re-encodagem");
}

#[test]
fn attachment_monta_url_publica_com_hash_e_alt() {
    let store = MediaStore::new(temp_dir("attachment"));
    let stored = store.store(&png_bytes(4, 4)).unwrap();
    let attachment = stored.attachment("https://lumen.pink/", Some("foto de teste".to_string()));
    assert_eq!(
        attachment.url,
        format!("https://lumen.pink/media/{}", stored.file_name)
    );
    assert_eq!(attachment.sha256.as_deref(), Some(stored.sha256.as_str()));
    assert_eq!(attachment.alt_text.as_deref(), Some("foto de teste"));
    assert_eq!(attachment.mime_type, "image/png");
}
