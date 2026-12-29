//! `get_receipt` shows the photo of a draft and of a committed voucher, and only that.

mod common;

use std::io::Cursor;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use common::{call, text, Fixture, Mode};
use image::{ImageFormat, Rgb, RgbImage};
use serde_json::{json, Value};

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    RgbImage::from_pixel(width, height, Rgb([200, 200, 200]))
        .write_to(&mut out, ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// The ids of the receipts of a new voucher.
fn receipts(server: &mut kirja_mcp::McpServer, tool: &str, files: &[(&str, &[u8])]) -> Vec<String> {
    let files: Vec<Value> = files
        .iter()
        .map(|(name, bytes)| json!({ "filename": name, "content_base64": B64.encode(bytes) }))
        .collect();
    let r = call(
        server,
        tool,
        json!({ "entry_date": "2026-02-01", "description": "Ravintola", "receipts": files, "lines": [
            { "account_code": "4000", "side": "debit", "amount": "50.00" },
            { "account_code": "1910", "side": "credit", "amount": "50.00" }
        ]}),
    );
    r["structuredContent"]["receipts"]
        .as_array()
        .unwrap_or_else(|| panic!("no receipts: {}", text(&r)))
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn the_photo_is_an_image_block_also_in_read_only_mode() {
    let fx = Fixture::new();
    let photo = png(1000, 4000);
    let mut server = fx.server(Mode::DirectCommit);
    let mut ids = receipts(&mut server, "create_staged_voucher", &[("a.png", &photo)]);
    ids.extend(receipts(
        &mut server,
        "commit_voucher",
        &[("b.png", &photo)],
    ));
    assert!(ids[0].starts_with("srcpt-") && ids[1].starts_with("rcpt-"));

    let mut server = fx.server(Mode::ReadOnly);
    for id in &ids {
        let r = call(&mut server, "get_receipt", json!({ "receipt_id": id }));
        assert_eq!(r["isError"], false, "{}", text(&r));
        // Clients that prefer structured content would not show the image.
        assert!(r.get("structuredContent").is_none());
        let meta: Value = serde_json::from_str(&text(&r)).unwrap();
        assert_eq!(meta["id"], id.as_str());
        assert_eq!(meta["byte_size"], photo.len());
        assert_eq!(meta["full_size"], json!({ "width": 1000, "height": 4000 }));

        let block = &r["content"][1];
        assert_eq!(block["type"], "image");
        assert_eq!(block["mimeType"], "image/jpeg");
        let jpeg = B64.decode(block["data"].as_str().unwrap()).unwrap();
        let shown = image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg).unwrap();
        assert_eq!((shown.width(), shown.height()), (500, 2000));

        let r = call(
            &mut server,
            "get_receipt",
            json!({ "receipt_id": id, "top_percent": 50 }),
        );
        let meta: Value = serde_json::from_str(&text(&r)).unwrap();
        assert_eq!(meta["shown"]["width"], 1000, "{meta}");
        assert_eq!(meta["shown"]["height"], 2000, "{meta}");
    }
}

#[test]
fn what_cannot_be_shown_is_an_error_that_says_why() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::Staging);
    let broken = b"\x89PNG\r\n\x1a\nnot an image";
    let ids = receipts(
        &mut server,
        "create_staged_voucher",
        &[
            ("a.pdf", b"%PDF-1.4\n%%EOF\n"),
            ("b.png", broken),
            ("c.png", &png(10, 10)),
        ],
    );
    for (args, why) in [
        (json!({ "receipt_id": ids[0] }), "PDF"),
        (json!({ "receipt_id": ids[1] }), "cannot be read"),
        (json!({ "receipt_id": "srcpt-missing" }), "no receipt has"),
        (json!({ "receipt_id": ids[2], "page": 2 }), "only one page"),
        (json!({ "receipt_id": ids[2], "page": 0 }), "'page' must be"),
        (
            json!({ "receipt_id": ids[2], "top_percent": 60, "bottom_percent": 40 }),
            "'top_percent' (60) must be less than 'bottom_percent' (40)",
        ),
        (
            json!({ "receipt_id": ids[2], "left_percent": 100 }),
            "'left_percent' (100) must be less than",
        ),
        (
            json!({ "receipt_id": ids[2], "bottom_percent": i64::MAX }),
            "'bottom_percent' must be at most 100",
        ),
    ] {
        let r = call(&mut server, "get_receipt", args);
        assert_eq!(r["isError"], true);
        assert!(text(&r).contains(why), "{}", text(&r));
    }
}
