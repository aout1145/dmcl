use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::meta::{Environment, ModKind, ModMeta};
use super::parse;
use super::scan;

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "dmcl-content-test-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_jar(path: &Path, entries: &[(&str, &[u8])]) {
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

fn parse_entries(entries: &[(&str, &[u8])]) -> Vec<ModMeta> {
    let dir = temp_dir();
    let path = dir.join("test.jar");
    write_jar(&path, entries);
    let metadata = parse::parse(&path);
    let _ = std::fs::remove_dir_all(&dir);
    metadata
}

#[test]
fn fabric_metadata_is_normalized() {
    let json = r#"{
        "schemaVersion": 1,
        "id": "example",
        "version": "1.2.3",
        "name": "Example",
        "description": "A test mod",
        "authors": ["Alice", {"name": "Bob"}],
        "contact": {"homepage": "https://example.com"},
        "license": "MIT",
        "icon": {"64": "assets/example/icon_64.png", "128": "assets/example/icon.png"},
        "environment": "client",
        "depends": {
            "fabricloader": ">=0.15",
            "minecraft": ">=1.21",
            "fabric-api": "*"
        },
        "recommends": {"sodium": ">=0.5"},
        "breaks": {"optifine": "*"}
    }"#;
    let metas = parse_entries(&[
        ("fabric.mod.json", json.as_bytes()),
        ("assets/example/icon.png", b"icon"),
    ]);

    assert_eq!(metas.len(), 1);
    let meta = &metas[0];
    assert_eq!(meta.kind, ModKind::Fabric);
    assert_eq!(meta.id, "example");
    assert_eq!(meta.name, "Example");
    assert_eq!(meta.version.as_deref(), Some("1.2.3"));
    assert_eq!(meta.authors, vec!["Alice".to_string(), "Bob".to_string()]);
    assert_eq!(meta.homepage.as_deref(), Some("https://example.com"));
    assert_eq!(meta.environment, Environment::Client);
    assert_eq!(meta.loader_range.as_deref(), Some(">=0.15"));
    assert_eq!(meta.minecraft_range.as_deref(), Some(">=1.21"));
    assert_eq!(meta.dependencies.len(), 2);
    assert!(meta
        .dependencies
        .iter()
        .any(|dependency| dependency.id == "fabric-api" && dependency.required));
    assert!(meta
        .dependencies
        .iter()
        .any(|dependency| dependency.id == "sodium" && !dependency.required));
    assert_eq!(meta.conflicts[0].id, "optifine");
    assert_eq!(meta.icon.as_deref(), Some(&b"icon"[..]));
}

#[test]
fn fabric_dependency_ranges_accept_arrays() {
    let json = r#"{
        "schemaVersion": 1,
        "id": "ranges",
        "version": "1",
        "depends": {
            "minecraft": [">=1.20", "<1.21"],
            "other": ["a", "b"]
        }
    }"#;
    let metas = parse_entries(&[("fabric.mod.json", json.as_bytes())]);

    assert_eq!(metas[0].minecraft_range.as_deref(), Some(">=1.20 || <1.21"));
    assert_eq!(
        metas[0].dependencies[0].version_range.as_deref(),
        Some("a || b")
    );
}

#[test]
fn icon_paths_cannot_escape_the_jar() {
    let json = r#"{"schemaVersion": 1, "id": "evil", "version": "1", "icon": "../icon.png"}"#;
    let metas = parse_entries(&[
        ("fabric.mod.json", json.as_bytes()),
        ("../icon.png", b"outside"),
    ]);

    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].icon, None);
}

#[test]
fn icon_falls_back_to_the_asset_directory() {
    let json = r#"{"schemaVersion": 1, "id": "fallback", "version": "1"}"#;
    let metas = parse_entries(&[
        ("fabric.mod.json", json.as_bytes()),
        ("assets/fallback/icon.png", b"asset"),
    ]);

    assert_eq!(metas[0].icon.as_deref(), Some(&b"asset"[..]));
}

#[test]
fn icon_falls_back_across_conventional_locations() {
    let json = r#"{"schemaVersion": 1, "id": "fallback", "version": "1"}"#;
    for (path, expected) in [
        ("pack.png", &b"pack"[..]),
        ("META-INF/icon.png", &b"meta"[..]),
        ("assets/fallback/logo.png", &b"logo"[..]),
        ("assets/fallback/textures/logo.png", &b"texture"[..]),
    ] {
        let metas = parse_entries(&[("fabric.mod.json", json.as_bytes()), (path, expected)]);

        assert_eq!(metas[0].icon.as_deref(), Some(expected), "{path}");
    }
}

#[test]
fn forge_file_level_logo_is_used() {
    let toml = r#"
        logoFile = "brand.png"

        [[mods]]
        modId = "brand"
        displayName = "Brand"
    "#;
    let metas = parse_entries(&[
        ("META-INF/mods.toml", toml.as_bytes()),
        ("brand.png", b"icon"),
    ]);

    assert_eq!(metas[0].icon.as_deref(), Some(&b"icon"[..]));
}

#[test]
fn forge_catalogue_icon_is_used() {
    let toml = r#"
        [[mods]]
        modId = "catalogue"
        displayName = "Catalogue"

        [modproperties.catalogue]
        catalogueImageIcon = "catalogue.png"
    "#;
    let metas = parse_entries(&[
        ("META-INF/mods.toml", toml.as_bytes()),
        ("catalogue.png", b"icon"),
    ]);

    assert_eq!(metas[0].icon.as_deref(), Some(&b"icon"[..]));
}

#[test]
fn legacy_logo_is_resolved_relative_to_assets() {
    let legacy = r#"[{
        "modid": "skinlayers",
        "name": "Skin Layers",
        "logoFile": "skinlayers/icon.png"
    }]"#;
    let metas = parse_entries(&[
        ("mcmod.info", legacy.as_bytes()),
        ("assets/skinlayers/icon.png", b"icon"),
    ]);

    assert_eq!(metas[0].icon.as_deref(), Some(&b"icon"[..]));
}

#[test]
fn declared_logo_drops_the_leading_slash() {
    let legacy = r#"[{
        "modid": "slash",
        "name": "Slash",
        "logoFile": "/assets/slash/icon.png"
    }]"#;
    let metas = parse_entries(&[
        ("mcmod.info", legacy.as_bytes()),
        ("assets/slash/icon.png", b"icon"),
    ]);

    assert_eq!(metas[0].icon.as_deref(), Some(&b"icon"[..]));
}

#[test]
fn forge_metadata_reads_multiple_mods_and_dependencies() {
    let toml = r#"
        modLoader = "javafml"
        loaderVersion = "[47,)"
        license = "MIT"

        [[mods]]
        modId = "alpha"
        version = "1.0.0"
        displayName = "Alpha"
        description = "First"
        authors = "Alice, Bob"
        displayURL = "https://example.com/alpha"
        logoFile = "alpha.png"

        [[mods]]
        modId = "beta"
        version = "2.0.0"
        displayName = "Beta"

        [[dependencies.alpha]]
        modId = "forge"
        mandatory = true
        versionRange = "[47,)"
        ordering = "NONE"
        side = "BOTH"

        [[dependencies.alpha]]
        modId = "minecraft"
        mandatory = true
        versionRange = "[1.20.1,1.21)"
        ordering = "NONE"
        side = "BOTH"

        [[dependencies.alpha]]
        modId = "other"
        mandatory = false
        versionRange = "[1.0,2.0)"
        ordering = "NONE"
        side = "CLIENT"
    "#;
    let metas = parse_entries(&[("META-INF/mods.toml", toml.as_bytes())]);

    assert_eq!(metas.len(), 2);
    let alpha = metas.iter().find(|meta| meta.id == "alpha").expect("alpha");
    assert_eq!(alpha.kind, ModKind::Forge);
    assert_eq!(alpha.authors, vec!["Alice".to_string(), "Bob".to_string()]);
    assert_eq!(alpha.loader_range.as_deref(), Some("[47,)"));
    assert_eq!(alpha.minecraft_range.as_deref(), Some("[1.20.1,1.21)"));
    assert_eq!(alpha.dependencies.len(), 1);
    assert_eq!(alpha.dependencies[0].id, "other");
    assert!(!alpha.dependencies[0].required);
    assert_eq!(alpha.dependencies[0].side, Some(Environment::Client));

    let beta = metas.iter().find(|meta| meta.id == "beta").expect("beta");
    assert_eq!(beta.name, "Beta");
    assert!(beta.dependencies.is_empty());
}

#[test]
fn forge_authors_accept_arrays() {
    let toml = r#"
        [[mods]]
        modId = "array-authors"
        authors = ["Alice", "Bob"]
    "#;
    let metas = parse_entries(&[("META-INF/mods.toml", toml.as_bytes())]);

    assert_eq!(
        metas[0].authors,
        vec!["Alice".to_string(), "Bob".to_string()]
    );
}

#[test]
fn neoforge_metadata_uses_dependency_types() {
    let toml = r#"
        modLoader = "javafml"
        loaderVersion = "[2,)"

        [[mods]]
        modId = "neo"
        version = "1.0.0"
        displayName = "Neo"

        [[dependencies.neo]]
        modId = "neoforge"
        type = "required"
        versionRange = "[2,)"
        ordering = "NONE"
        side = "BOTH"

        [[dependencies.neo]]
        modId = "minecraft"
        type = "required"
        versionRange = "[1.21,1.22)"
        ordering = "NONE"
        side = "BOTH"

        [[dependencies.neo]]
        modId = "broken"
        type = "incompatible"
        versionRange = "[1,2)"
        ordering = "NONE"
        side = "BOTH"
    "#;
    let metas = parse_entries(&[("META-INF/neoforge.mods.toml", toml.as_bytes())]);

    assert_eq!(metas.len(), 1);
    let meta = &metas[0];
    assert_eq!(meta.kind, ModKind::NeoForge);
    assert_eq!(meta.loader_range.as_deref(), Some("[2,)"));
    assert_eq!(meta.minecraft_range.as_deref(), Some("[1.21,1.22)"));
    assert_eq!(meta.conflicts.len(), 1);
    assert_eq!(meta.conflicts[0].id, "broken");
}

#[test]
fn forge_file_with_neoforge_dependency_is_marked_neoforge() {
    let toml = r#"
        [[mods]]
        modId = "neo"
        version = "1"

        [[dependencies.neo]]
        modId = "neoforge"
        mandatory = true
        versionRange = "[1,)"
    "#;
    let metas = parse_entries(&[("META-INF/mods.toml", toml.as_bytes())]);

    assert_eq!(metas[0].kind, ModKind::NeoForge);
}

#[test]
fn legacy_info_is_parsed_and_fills_missing_forge_fields() {
    let forge = r#"
        [[mods]]
        modId = "legacy"
    "#;
    let legacy = r#"[{
        "modid": "legacy",
        "name": "Legacy Name",
        "description": "Old description",
        "version": "1.7.10-1.0",
        "mcversion": "1.7.10",
        "authorList": ["Alice"],
        "url": "https://example.com/legacy",
        "logoFile": "legacy.png",
        "dependencies": ["base"],
        "requiredMods": ["other:1.0"]
    }]"#;
    let metas = parse_entries(&[
        ("META-INF/mods.toml", forge.as_bytes()),
        ("mcmod.info", legacy.as_bytes()),
        ("legacy.png", b"icon"),
    ]);

    assert_eq!(metas.len(), 1);
    let meta = &metas[0];
    assert_eq!(meta.kind, ModKind::Forge);
    assert_eq!(meta.name, "Legacy Name");
    assert_eq!(meta.description.as_deref(), Some("Old description"));
    assert_eq!(meta.version.as_deref(), Some("1.7.10-1.0"));
    assert_eq!(meta.minecraft_range.as_deref(), Some("1.7.10"));
    assert_eq!(meta.authors, vec!["Alice".to_string()]);
    assert_eq!(meta.homepage.as_deref(), Some("https://example.com/legacy"));
    assert_eq!(meta.dependencies.len(), 2);
    assert!(meta
        .dependencies
        .iter()
        .any(|dependency| dependency.id == "other"
            && dependency.version_range.as_deref() == Some("1.0")));
    assert_eq!(meta.icon.as_deref(), Some(&b"icon"[..]));
}

#[test]
fn legacy_info_accepts_the_mod_list_object() {
    let legacy = r#"{
        "modVersion": 1,
        "modList": [{"modid": "old", "name": "Old", "mcversion": "1.6.4"}]
    }"#;
    let metas = parse_entries(&[("mcmod.info", legacy.as_bytes())]);

    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].id, "old");
    assert_eq!(metas[0].kind, ModKind::Forge);
}

#[test]
fn quilt_metadata_is_parsed() {
    let json = r#"{
        "schema_version": 1,
        "quilt_loader": {
            "id": "qmod",
            "version": "1.0.0",
            "metadata": {
                "name": "Quilt Mod",
                "description": "Test",
                "license": "MIT",
                "contributors": {"Alice": "Author", "Bob": ["Contributor"]},
                "contact": {"homepage": "https://example.com"},
                "icon": "qicon.png"
            },
            "depends": [
                {"id": "quilt_loader", "versions": ">=0.20"},
                {"id": "minecraft", "versions": ">=1.20"},
                {"id": "qsl", "versions": ">=1.0"}
            ],
            "breaks": [{"id": "bad", "versions": "<1.0"}]
        },
        "minecraft": {"environment": "client"}
    }"#;
    let metas = parse_entries(&[("quilt.mod.json", json.as_bytes()), ("qicon.png", b"icon")]);

    assert_eq!(metas.len(), 1);
    let meta = &metas[0];
    assert_eq!(meta.kind, ModKind::Quilt);
    assert_eq!(meta.id, "qmod");
    assert_eq!(meta.name, "Quilt Mod");
    assert_eq!(meta.authors, vec!["Alice".to_string(), "Bob".to_string()]);
    assert_eq!(meta.license.as_deref(), Some("MIT"));
    assert_eq!(meta.environment, Environment::Client);
    assert_eq!(meta.loader_range.as_deref(), Some(">=0.20"));
    assert_eq!(meta.minecraft_range.as_deref(), Some(">=1.20"));
    assert_eq!(meta.dependencies.len(), 1);
    assert_eq!(meta.dependencies[0].id, "qsl");
    assert_eq!(meta.conflicts[0].id, "bad");
    assert_eq!(meta.icon.as_deref(), Some(&b"icon"[..]));
}

#[test]
fn multi_loader_jar_returns_one_meta_per_format() {
    let fabric = r#"{"schemaVersion": 1, "id": "multi", "version": "1", "name": "Multi"}"#;
    let forge = "[[mods]]\nmodId = \"multi\"\nversion = \"1\"\ndisplayName = \"Multi\"\n";
    let metas = parse_entries(&[
        ("fabric.mod.json", fabric.as_bytes()),
        ("META-INF/mods.toml", forge.as_bytes()),
    ]);

    assert_eq!(metas.len(), 2);
    assert!(metas.iter().any(|meta| meta.kind == ModKind::Fabric));
    assert!(metas.iter().any(|meta| meta.kind == ModKind::Forge));
}

#[tokio::test]
async fn scan_lists_top_level_jar_files() {
    let dir = temp_dir();
    let mods = dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    write_jar(
        &mods.join("a.jar"),
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion": 1, "id": "a", "version": "1"}"#,
        )],
    );
    write_jar(
        &mods.join("b.jar.disabled"),
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion": 1, "id": "b", "version": "1"}"#,
        )],
    );
    std::fs::write(mods.join("c.zip"), b"not a mod").unwrap();
    std::fs::write(mods.join("notes.txt"), b"notes").unwrap();
    std::fs::create_dir_all(mods.join("nested")).unwrap();
    write_jar(
        &mods.join("nested/d.jar"),
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion": 1, "id": "d", "version": "1"}"#,
        )],
    );
    std::fs::write(mods.join("broken.jar"), b"not a zip").unwrap();

    let scanned = scan::scan(&dir).await.unwrap();
    let names: Vec<_> = scanned
        .iter()
        .map(|(path, _)| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["a.jar", "b.jar.disabled", "broken.jar"]);
    assert_eq!(scanned[0].1[0].id, "a");
    assert_eq!(scanned[1].1[0].id, "b");
    assert!(scanned[2].1.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn scan_missing_mods_dir_is_empty() {
    let dir = temp_dir();

    assert!(scan::scan(&dir).await.unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn scan_keeps_file_order_when_parsing_in_parallel() {
    let dir = temp_dir();
    let mods = dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    for index in 0..12 {
        let json = format!(r#"{{"schemaVersion": 1, "id": "mod{index}", "version": "1"}}"#);
        write_jar(
            &mods.join(format!("mod{index:02}.jar")),
            &[("fabric.mod.json", json.as_bytes())],
        );
    }

    let scanned = scan::scan(&dir).await.unwrap();
    let ids: Vec<_> = scanned
        .iter()
        .map(|(_, metas)| metas[0].id.as_str())
        .collect();
    let expected: Vec<String> = (0..12).map(|index| format!("mod{index}")).collect();
    assert_eq!(ids, expected);

    let _ = std::fs::remove_dir_all(&dir);
}
