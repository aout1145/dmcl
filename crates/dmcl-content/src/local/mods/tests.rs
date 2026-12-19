use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use sha1::{Digest, Sha1};

use super::meta::ParsedMeta;
use super::{parse, scan};
use crate::model::Loader;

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

fn parse_entries(entries: &[(&str, &[u8])]) -> Vec<ParsedMeta> {
    parse_named("test.jar", entries)
}

fn parse_named(file_name: &str, entries: &[(&str, &[u8])]) -> Vec<ParsedMeta> {
    let dir = temp_dir();
    let path = dir.join(file_name);
    write_jar(&path, entries);
    let metadata = parse::parse(&path);
    let _ = std::fs::remove_dir_all(&dir);
    metadata
}

#[test]
fn fabric_metadata_keeps_display_fields_only() {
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
        "depends": {"fabricloader": ">=0.15", "minecraft": ">=1.21"},
        "breaks": {"optifine": "*"}
    }"#;
    let metas = parse_entries(&[
        ("fabric.mod.json", json.as_bytes()),
        ("assets/example/icon.png", b"icon"),
    ]);

    assert_eq!(metas.len(), 1);
    let meta = &metas[0];
    assert_eq!(meta.loader, Some(Loader::Fabric));
    assert_eq!(meta.id.as_deref(), Some("example"));
    assert_eq!(meta.name, "Example");
    assert_eq!(meta.version.as_deref(), Some("1.2.3"));
    assert_eq!(meta.description.as_deref(), Some("A test mod"));
    assert_eq!(meta.icon.as_deref(), Some(&b"icon"[..]));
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
fn forge_metadata_reads_multiple_mods() {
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
    "#;
    let metas = parse_entries(&[("META-INF/mods.toml", toml.as_bytes())]);

    assert_eq!(metas.len(), 2);
    let alpha = metas
        .iter()
        .find(|meta| meta.id.as_deref() == Some("alpha"))
        .expect("alpha");
    assert_eq!(alpha.loader, Some(Loader::Forge));
    assert_eq!(alpha.name, "Alpha");
    assert_eq!(alpha.version.as_deref(), Some("1.0.0"));
    assert_eq!(alpha.description.as_deref(), Some("First"));

    let beta = metas
        .iter()
        .find(|meta| meta.id.as_deref() == Some("beta"))
        .expect("beta");
    assert_eq!(beta.name, "Beta");
}

#[test]
fn neoforge_file_uses_neoforge_loader() {
    let toml = r#"
        [[mods]]
        modId = "neo"
        version = "1.0.0"
        displayName = "Neo"
    "#;
    let metas = parse_entries(&[("META-INF/neoforge.mods.toml", toml.as_bytes())]);

    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].loader, Some(Loader::NeoForge));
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

    assert_eq!(metas[0].loader, Some(Loader::NeoForge));
}

#[test]
fn legacy_info_fills_missing_forge_fields() {
    let forge = r#"
        [[mods]]
        modId = "legacy"
    "#;
    let legacy = r#"[{
        "modid": "legacy",
        "name": "Legacy Name",
        "description": "Old description",
        "version": "1.7.10-1.0",
        "logoFile": "legacy.png"
    }]"#;
    let metas = parse_entries(&[
        ("META-INF/mods.toml", forge.as_bytes()),
        ("mcmod.info", legacy.as_bytes()),
        ("legacy.png", b"icon"),
    ]);

    assert_eq!(metas.len(), 1);
    let meta = &metas[0];
    assert_eq!(meta.loader, Some(Loader::Forge));
    assert_eq!(meta.name, "Legacy Name");
    assert_eq!(meta.description.as_deref(), Some("Old description"));
    assert_eq!(meta.version.as_deref(), Some("1.7.10-1.0"));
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
    assert_eq!(metas[0].id.as_deref(), Some("old"));
    assert_eq!(metas[0].loader, Some(Loader::Forge));
}

#[test]
fn quilt_metadata_keeps_display_fields_only() {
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
                {"id": "minecraft", "versions": ">=1.20"}
            ],
            "breaks": [{"id": "bad", "versions": "<1.0"}]
        },
        "minecraft": {"environment": "client"}
    }"#;
    let metas = parse_entries(&[("quilt.mod.json", json.as_bytes()), ("qicon.png", b"icon")]);

    assert_eq!(metas.len(), 1);
    let meta = &metas[0];
    assert_eq!(meta.loader, Some(Loader::Quilt));
    assert_eq!(meta.id.as_deref(), Some("qmod"));
    assert_eq!(meta.name, "Quilt Mod");
    assert_eq!(meta.version.as_deref(), Some("1.0.0"));
    assert_eq!(meta.description.as_deref(), Some("Test"));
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
    assert!(metas.iter().any(|meta| meta.loader == Some(Loader::Fabric)));
    assert!(metas.iter().any(|meta| meta.loader == Some(Loader::Forge)));
}

#[test]
fn fml_service_provider_without_metadata_is_a_forge_mod() {
    let metas = parse_named(
        "renamed.jar",
        &[(
            "META-INF/services/cpw.mods.modlauncher.api.ITransformationService",
            b"example.TransformationService",
        )],
    );

    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].loader, Some(Loader::Forge));
    assert_eq!(metas[0].id, None);
    assert_eq!(metas[0].name, "renamed");
}

#[test]
fn coremod_manifest_marker_is_a_forge_mod() {
    for manifest in [
        "Manifest-Version: 1.0\nTweakClass: example.Tweaker\n",
        "Manifest-Version: 1.0\nFMLCorePlugin: example.Core\n",
    ] {
        let metas = parse_named(
            "coremod.jar.disabled",
            &[("META-INF/MANIFEST.MF", manifest.as_bytes())],
        );

        assert_eq!(metas.len(), 1, "{manifest}");
        assert_eq!(metas[0].loader, Some(Loader::Forge));
        assert_eq!(metas[0].name, "coremod");
    }
}

#[test]
fn optifine_version_comes_from_the_jar_not_the_file_name() {
    let metas = parse_named(
        "renamed.jar",
        &[
            (
                "META-INF/MANIFEST.MF",
                b"Manifest-Version: 1.0\nTweakClass: optifine.OptiFineForgeTweaker\n",
            ),
            ("Config.class", b"\x01\x00\x16OptiFine_1.12.2_HD_U_G5\x00"),
        ],
    );

    assert_eq!(metas.len(), 1);
    let meta = &metas[0];
    assert_eq!(meta.loader, Some(Loader::Forge));
    assert_eq!(meta.id.as_deref(), Some("optifine"));
    assert_eq!(meta.name, "OptiFine");
    assert_eq!(meta.version.as_deref(), Some("1.12.2_HD_U_G5"));
    assert!(meta.icon.as_ref().is_some_and(|icon| !icon.is_empty()));
}

#[test]
fn optifine_replaces_the_useless_mods_toml_version() {
    let toml = "[[mods]]\nmodId = \"optifine\"\nversion = \"1.0.0\"\ndisplayName = \"OptiFine\"\n";
    let metas = parse_named(
        "OptiFine_1.20.1_HD_U_I6.jar",
        &[
            ("META-INF/mods.toml", toml.as_bytes()),
            (
                "META-INF/services/cpw.mods.modlauncher.api.ITransformationService",
                b"optifine.OptiFineTransformationService",
            ),
            (
                "srg/net/optifine/Config.class",
                b"\x01\x00\x16OptiFine_1.20.1_HD_U_I6\x00",
            ),
        ],
    );

    assert_eq!(metas.len(), 1);
    let meta = &metas[0];
    assert_eq!(meta.id.as_deref(), Some("optifine"));
    assert_eq!(meta.name, "OptiFine");
    assert_eq!(meta.version.as_deref(), Some("1.20.1_HD_U_I6"));
}

#[test]
fn optifine_without_forge_support_has_no_loader() {
    // 1.13.2 的 OptiFine 只用于原版：Forge 1.13 起改用 ModLauncher，不再读取 TweakClass。
    let metas = parse_named(
        "OptiFine_1.13.2_HD_U_E7.jar",
        &[
            (
                "META-INF/MANIFEST.MF",
                b"Manifest-Version: 1.0\nTweakClass: optifine.OptiFineForgeTweaker\n",
            ),
            ("Config.class", b"\x01\x00\x16OptiFine_1.13.2_HD_U_E7\x00"),
        ],
    );

    assert_eq!(metas.len(), 1);
    let meta = &metas[0];
    assert_eq!(meta.loader, None);
    assert_eq!(meta.id.as_deref(), Some("optifine"));
    assert_eq!(meta.name, "OptiFine");
    assert_eq!(meta.version.as_deref(), Some("1.13.2_HD_U_E7"));
    assert!(meta.icon.as_ref().is_some_and(|icon| !icon.is_empty()));
}

#[test]
fn optifine_is_detected_without_any_fml_declaration() {
    let metas = parse_named(
        "renamed.jar",
        &[("Config.class", b"\x01\x00\x16OptiFine_1.13.2_HD_U_E7\x00")],
    );

    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].name, "OptiFine");
    assert_eq!(metas[0].version.as_deref(), Some("1.13.2_HD_U_E7"));
    assert_eq!(metas[0].loader, None);
}

#[test]
fn optifine_without_a_version_class_keeps_the_display_fields() {
    let metas = parse_named(
        "OptiFine.jar",
        &[(
            "META-INF/services/cpw.mods.modlauncher.api.ITransformationService",
            b"optifine.OptiFineTransformationService",
        )],
    );

    assert_eq!(metas.len(), 1);
    let meta = &metas[0];
    assert_eq!(meta.name, "OptiFine");
    assert_eq!(meta.version, None);
    assert!(meta.icon.as_ref().is_some_and(|icon| !icon.is_empty()));
}

#[test]
fn empty_manifest_marker_is_ignored() {
    let metas = parse_named(
        "plain.jar",
        &[(
            "META-INF/MANIFEST.MF",
            b"Manifest-Version: 1.0\nTweakClass:\n",
        )],
    );

    assert!(metas.is_empty());
}

#[test]
fn unrelated_service_is_ignored() {
    let metas = parse_named(
        "library.jar",
        &[("META-INF/services/com.example.Service", b"example.Impl")],
    );

    assert!(metas.is_empty());
}

#[tokio::test]
async fn scan_lists_top_level_jar_files_with_sha1() {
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

    let scanned = scan(&dir.join("mods")).await.unwrap();
    let names: Vec<_> = scanned
        .iter()
        .map(|content| {
            content
                .path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, ["a.jar", "b.jar.disabled", "broken.jar"]);

    let a = &scanned[0];
    assert_eq!(a.entries[0].id.as_deref(), Some("a"));
    assert_eq!(a.entries[0].loader, Some(Loader::Fabric));
    let expected = hex::encode(Sha1::digest(std::fs::read(&a.path).unwrap()));
    assert_eq!(a.sha1, expected);

    assert_eq!(scanned[1].entries[0].id.as_deref(), Some("b"));
    assert!(scanned[2].entries.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn scan_drops_formatting_codes_from_display_names() {
    let dir = temp_dir();
    let mods = dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    write_jar(
        &mods.join("colored.jar"),
        &[(
            "fabric.mod.json",
            r#"{"schemaVersion": 1, "id": "colored", "version": "1", "name": "§aColor§r Mod"}"#
                .as_bytes(),
        )],
    );

    let scanned = scan(&dir.join("mods")).await.unwrap();
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0].entries[0].name, "Color Mod");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn scan_missing_mods_dir_is_empty() {
    let dir = temp_dir();

    assert!(scan(&dir.join("mods")).await.unwrap().is_empty());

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

    let scanned = scan(&dir.join("mods")).await.unwrap();
    let ids: Vec<_> = scanned
        .iter()
        .map(|content| content.entries[0].id.as_deref().unwrap())
        .collect();
    let expected: Vec<String> = (0..12).map(|index| format!("mod{index}")).collect();
    assert_eq!(ids, expected);

    let _ = std::fs::remove_dir_all(&dir);
}
