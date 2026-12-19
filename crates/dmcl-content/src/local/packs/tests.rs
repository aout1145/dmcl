use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use sha1::{Digest, Sha1};

use super::{meta, scan};
use crate::model::ContentType;

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "dmcl-content-pack-test-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let mut buffer = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut buffer));
        for (name, data) in entries {
            let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    std::fs::write(path, buffer).unwrap();
}

#[test]
fn description_flattens_text_components_and_drops_formatting() {
    let bytes = br#"{"pack":{"pack_format":15,"description":{"text":"\u00a7aGreen","extra":[{"text":" and "},{"text":"more"}]}}}"#;

    assert_eq!(meta::description(bytes).as_deref(), Some("Green and more"));
}

#[test]
fn description_accepts_a_component_array() {
    let bytes = br#"{"pack":{"description":["A",{"text":"B"},"C"]}}"#;

    assert_eq!(meta::description(bytes).as_deref(), Some("ABC"));
}

#[test]
fn description_is_absent_without_a_pack_description() {
    assert_eq!(meta::description(br#"{"pack":{"pack_format":15}}"#), None);
    assert_eq!(meta::description(br#"{"pack":{"description":"  "}}"#), None);
    assert_eq!(meta::description(b"not json"), None);
}

#[tokio::test]
async fn resource_pack_reads_description_and_icon() {
    let dir = temp_dir();
    let packs = dir.join("resourcepacks");
    std::fs::create_dir_all(&packs).unwrap();
    write_zip(
        &packs.join("My.Pack.zip"),
        &[
            (
                "pack.mcmeta",
                br#"{"pack":{"pack_format":15,"description":"A resource pack"}}"#,
            ),
            ("pack.png", b"icon"),
        ],
    );

    let scanned = scan(&dir.join("resourcepacks"), ContentType::ResourcePack)
        .await
        .unwrap();
    assert_eq!(scanned.len(), 1);
    let content = &scanned[0];
    assert_eq!(content.kind, ContentType::ResourcePack);
    assert_eq!(content.entries[0].name, "My.Pack");
    assert_eq!(
        content.entries[0].description.as_deref(),
        Some("A resource pack")
    );
    assert_eq!(content.entries[0].icon.as_deref(), Some(&b"icon"[..]));
    let expected = hex::encode(Sha1::digest(std::fs::read(&content.path).unwrap()));
    assert_eq!(content.sha1, expected);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn pack_name_drops_formatting_codes() {
    let dir = temp_dir();
    let packs = dir.join("resourcepacks");
    std::fs::create_dir_all(&packs).unwrap();
    write_zip(&packs.join("§a(1.8)§b §l原-材质§e1.0.1§f.zip"), &[]);

    let scanned = scan(&dir.join("resourcepacks"), ContentType::ResourcePack)
        .await
        .unwrap();
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0].entries[0].name, "(1.8) 原-材质1.0.1");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn shader_pack_only_reads_the_name_and_icon() {
    let dir = temp_dir();
    let packs = dir.join("shaderpacks");
    std::fs::create_dir_all(&packs).unwrap();
    write_zip(
        &packs.join("Shader_v8.2.zip"),
        &[
            ("pack.mcmeta", br#"{"pack":{"description":"not standard"}}"#),
            ("pack.png", b"icon"),
            ("shaders/shaders.properties", b"screen = x"),
        ],
    );

    let scanned = scan(&dir.join("shaderpacks"), ContentType::ShaderPack)
        .await
        .unwrap();
    assert_eq!(scanned.len(), 1);
    let entry = &scanned[0].entries[0];
    assert_eq!(entry.name, "Shader_v8.2");
    assert_eq!(entry.description, None);
    assert_eq!(entry.icon.as_deref(), Some(&b"icon"[..]));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn unpacked_packs_keep_their_directory_name_and_have_no_hash() {
    let dir = temp_dir();
    let resource = dir.join("resourcepacks/Pack.Name");
    std::fs::create_dir_all(&resource).unwrap();
    std::fs::write(
        resource.join("pack.mcmeta"),
        br#"{"pack":{"description":"folder"}}"#,
    )
    .unwrap();
    std::fs::write(resource.join("pack.png"), b"icon").unwrap();

    let scanned = scan(&dir.join("resourcepacks"), ContentType::ResourcePack)
        .await
        .unwrap();
    assert_eq!(scanned.len(), 1);
    let content = &scanned[0];
    assert_eq!(content.sha1, "");
    assert_eq!(content.entries[0].name, "Pack.Name");
    assert_eq!(content.entries[0].description.as_deref(), Some("folder"));
    assert_eq!(content.entries[0].icon.as_deref(), Some(&b"icon"[..]));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn disabled_and_hidden_entries() {
    let dir = temp_dir();
    let packs = dir.join("shaderpacks");
    std::fs::create_dir_all(&packs).unwrap();
    write_zip(&packs.join("a.zip"), &[]);
    write_zip(&packs.join("b.zip.disabled"), &[]);
    write_zip(&packs.join(".hidden.zip"), &[]);
    std::fs::create_dir_all(packs.join(".hidden")).unwrap();
    std::fs::create_dir_all(packs.join("nested")).unwrap();
    write_zip(&packs.join("nested/inner.zip"), &[]);
    std::fs::write(packs.join("notes.txt"), b"notes").unwrap();

    let scanned = scan(&dir.join("shaderpacks"), ContentType::ShaderPack)
        .await
        .unwrap();
    let names: Vec<_> = scanned
        .iter()
        .map(|content| content.entries[0].name.as_str())
        .collect();
    assert_eq!(names, ["a", "b", "nested"]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn broken_zip_is_listed_by_file_name() {
    let dir = temp_dir();
    let packs = dir.join("resourcepacks");
    std::fs::create_dir_all(&packs).unwrap();
    std::fs::write(packs.join("broken.zip"), b"not a zip").unwrap();

    let scanned = scan(&dir.join("resourcepacks"), ContentType::ResourcePack)
        .await
        .unwrap();
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0].entries[0].name, "broken");
    assert_eq!(scanned[0].entries[0].description, None);
    assert_eq!(scanned[0].entries[0].icon, None);
    assert!(!scanned[0].sha1.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn scan_missing_pack_directory_is_empty() {
    let dir = temp_dir();

    assert!(
        scan(&dir.join("resourcepacks"), ContentType::ResourcePack)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        scan(&dir.join("shaderpacks"), ContentType::ShaderPack)
            .await
            .unwrap()
            .is_empty()
    );

    let _ = std::fs::remove_dir_all(&dir);
}
