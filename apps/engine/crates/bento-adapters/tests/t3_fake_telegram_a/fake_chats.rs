use std::collections::{BTreeMap, BTreeSet};

use bento_adapters::fake_telegram::FAKE_USER;
use bento_adapters::fake_telegram::media::{jpeg_bytes, mp4_bytes, pdf_bytes, png_bytes};
use bento_domain::telegram::{OutgoingFile, TelegramChat, TelegramChatKind, TelegramMediaKind};

use crate::support::{cloud, make_device, sign_in};

const CARLOS: i64 = 777000002;

#[tokio::test]
async fn list_chats_offers_saved_messages_and_seeded_chats_but_not_vault_channels() {
    let directory = tempfile::tempdir().unwrap();
    let device = make_device(directory.path(), None, "device", |_| {});
    sign_in(&device).await;
    device.transport.create_vault("vlt_demo", None).await.unwrap();
    let news = cloud(directory.path(), None)
        .create_channel("Noticias", "Canal público", false, None)
        .unwrap();

    let chats = device.chats.list_chats(None, 100).await.unwrap();

    assert_eq!(
        chats[0],
        TelegramChat {
            id: FAKE_USER.user_id,
            title: "Saved Messages".to_owned(),
            kind: TelegramChatKind::Saved,
        }
    );
    let titles: BTreeSet<&str> = chats.iter().map(|chat| chat.title.as_str()).collect();
    assert_eq!(
        titles,
        BTreeSet::from(["Saved Messages", "Carlos Ruiz", "Familia", "Noticias"])
    );
    assert_eq!(chats.iter().find(|chat| chat.title == "Noticias").unwrap().id, news.id);
    assert_eq!(
        device.chats.list_chats(Some("fam"), 100).await.unwrap(),
        vec![TelegramChat {
            id: -400000001,
            title: "Familia".to_owned(),
            kind: TelegramChatKind::Group,
        }]
    );
    assert_eq!(device.chats.list_chats(None, 2).await.unwrap().len(), 2);
}

#[tokio::test]
async fn list_media_pages_newest_first_and_filters_by_kind() {
    let directory = tempfile::tempdir().unwrap();
    let device = make_device(directory.path(), None, "device", |_| {});
    sign_in(&device).await;
    let chats = &device.chats;

    let saved = chats.list_media(FAKE_USER.user_id, None, 100, "all").await.unwrap();
    let carlos = chats.list_media(CARLOS, None, 100, "all").await.unwrap();

    let described: Vec<(&str, TelegramMediaKind, &str)> = saved
        .iter()
        .map(|item| (item.filename.as_str(), item.kind, item.mime_type.as_str()))
        .collect();
    assert_eq!(
        described,
        vec![
            ("atardecer.jpg", TelegramMediaKind::Photo, "image/jpeg"),
            ("recibo-cafe.pdf", TelegramMediaKind::Document, "application/pdf"),
        ]
    );
    let kinds: Vec<TelegramMediaKind> = carlos.iter().map(|item| item.kind).collect();
    assert_eq!(kinds, vec![TelegramMediaKind::Video, TelegramMediaKind::Photo]);
    assert_eq!(
        chats.list_media(CARLOS, None, 100, "photo").await.unwrap(),
        vec![carlos[1].clone()]
    );
    assert_eq!(
        chats
            .list_media(CARLOS, Some(carlos[0].message_id), 100, "all")
            .await
            .unwrap(),
        vec![carlos[1].clone()]
    );
    assert_eq!(
        chats.list_media(CARLOS, None, 1, "all").await.unwrap(),
        vec![carlos[0].clone()]
    );
    assert!(
        saved
            .iter()
            .chain(carlos.iter())
            .all(|item| item.size_bytes.is_some_and(|size| size > 0))
    );
    assert_eq!(
        chats.list_media(CARLOS, None, 100, "sticker").await.unwrap_err().code,
        "validation_failed"
    );
}

#[tokio::test]
async fn downloaded_seed_media_are_valid_files() {
    let directory = tempfile::tempdir().unwrap();
    let device = make_device(directory.path(), None, "device", |_| {});
    sign_in(&device).await;
    let chats = &device.chats;
    let mut downloaded: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for chat in chats.list_chats(None, 100).await.unwrap() {
        for item in chats.list_media(chat.id, None, 100, "all").await.unwrap() {
            let target = chats
                .download_media(
                    chat.id,
                    item.message_id,
                    &directory.path().join("out").join(&item.filename),
                )
                .await
                .unwrap();
            let bytes = std::fs::read(target).unwrap();
            assert_eq!(Some(bytes.len() as i64), item.size_bytes);
            downloaded.insert(item.filename.clone(), bytes);
        }
    }

    let names: BTreeSet<&str> = downloaded.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        BTreeSet::from([
            "atardecer.jpg",
            "recibo-cafe.pdf",
            "playa.png",
            "paseo.mp4",
            "cumpleanos.jpg",
            "notas.txt",
        ])
    );
    assert_png(&downloaded["playa.png"]);
    assert_jpeg(&downloaded["atardecer.jpg"]);
    let pdf = &downloaded["recibo-cafe.pdf"];
    assert!(pdf.starts_with(b"%PDF-1.4") && pdf.ends_with(b"%%EOF\n"));
    assert_eq!(&downloaded["paseo.mp4"][4..8], b"ftyp");
}

#[tokio::test]
async fn send_file_posts_a_document_with_caption() {
    let directory = tempfile::tempdir().unwrap();
    let device = make_device(directory.path(), None, "device", |_| {});
    sign_in(&device).await;
    let source = directory.path().join("plain.bin");
    std::fs::write(&source, b"decrypted original").unwrap();

    device
        .chats
        .send_file(
            CARLOS,
            &source,
            &OutgoingFile {
                filename: "Factura marzo.pdf".into(),
                ..OutgoingFile::default()
            },
            Some("Aquí está"),
            None,
        )
        .await
        .unwrap();

    let (_, messages) = cloud(directory.path(), None).read_chat(CARLOS, None).unwrap();
    let sent = messages.last().unwrap();
    assert_eq!(sent.text.as_deref(), Some("Aquí está"));
    let media = sent.media.as_ref().unwrap();
    assert_eq!(
        (media.kind, media.filename.as_str(), media.mime_type.as_str()),
        (TelegramMediaKind::Document, "Factura marzo.pdf", "application/pdf")
    );
    assert_eq!(
        device.chats.list_media(CARLOS, None, 100, "all").await.unwrap()[0].filename,
        "Factura marzo.pdf"
    );
    let caption = "x".repeat(1025);
    assert_eq!(
        device
            .chats
            .send_file(
                CARLOS,
                &source,
                &OutgoingFile {
                    filename: "x.bin".into(),
                    ..OutgoingFile::default()
                },
                Some(&caption),
                None,
            )
            .await
            .unwrap_err()
            .code,
        "validation_failed"
    );
}

#[test]
fn media_generators_produce_well_formed_files() {
    assert_png(&png_bytes(8, 4, &[(255, 0, 0), (0, 0, 255)]));
    assert_jpeg(&jpeg_bytes(16, 8, &[(255, 255, 255), (0, 0, 0)]).unwrap());
    assert!(jpeg_bytes(10, 8, &[(0, 0, 0)]).unwrap_err().contains("multiples of 8"));
    let pdf = pdf_bytes("Total (COP) \\ 12");
    assert!(contains(&pdf, b"(Total \\(COP\\) \\\\ 12)"));
    let text = String::from_utf8(pdf.clone()).unwrap();
    let after = text.rsplit_once("startxref\n").unwrap().1;
    let offset: usize = after.split_once('\n').unwrap().0.parse().unwrap();
    assert!(pdf[offset..].starts_with(b"xref"));
    assert_eq!(&mp4_bytes()[4..8], b"ftyp");
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn assert_png(data: &[u8]) {
    assert_eq!(&data[..8], b"\x89PNG\r\n\x1a\n");
    let mut position = 8;
    let mut kinds: Vec<&[u8]> = Vec::new();
    while position < data.len() {
        let length = u32::from_be_bytes(data[position..position + 4].try_into().unwrap()) as usize;
        let kind = &data[position + 4..position + 8];
        let body = &data[position + 8..position + 8 + length];
        let crc = u32::from_be_bytes(data[position + 8 + length..position + 12 + length].try_into().unwrap());
        let mut checked = kind.to_vec();
        checked.extend_from_slice(body);
        assert_eq!(crc32(&checked), crc);
        kinds.push(kind);
        position += 12 + length;
    }
    assert_eq!(kinds, vec![b"IHDR".as_slice(), b"IDAT", b"IEND"]);
}

fn assert_jpeg(data: &[u8]) {
    assert!(data.starts_with(&[0xFF, 0xD8, 0xFF, 0xE0]) && data.ends_with(&[0xFF, 0xD9]));
    let mut markers = Vec::new();
    let mut position = 2;
    while data[position] == 0xFF && data[position + 1] != 0xDA {
        markers.push(data[position + 1]);
        let length = u16::from_be_bytes([data[position + 2], data[position + 3]]) as usize;
        position += 2 + length;
    }
    assert_eq!(markers, vec![0xE0, 0xDB, 0xC0, 0xC4, 0xC4]);
    let scan = &data[position..data.len() - 2];
    for index in 0..scan.len() - 1 {
        if scan[index] == 0xFF {
            assert!(matches!(scan[index + 1], 0x00 | 0xDA));
        }
    }
}
