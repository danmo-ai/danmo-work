//! Live updater checks against a real manifest (ignored by default).
//!
//! ```bash
//! # serve out/desktop/native/updater over HTTP first
//! DQ_UPDATE_MANIFEST=http://127.0.0.1:8899/latest.json \
//!   cargo test --test updater_live -- --ignored
//! ```

#[test]
#[ignore]
fn checks_and_downloads_a_signed_update() {
    let manifest = std::env::var("DQ_UPDATE_MANIFEST").expect("set DQ_UPDATE_MANIFEST");
    std::env::set_var("DQ_UPDATE_MANIFEST", manifest);
    let update = danmo_work_native::updater::check()
        .expect("manifest fetch")
        .expect("manifest should be newer than this build");
    let path = danmo_work_native::updater::download(&update).expect("download + verify");
    let size = std::fs::metadata(&path).expect("artifact on disk").len();
    assert!(size > 1024, "artifact looks empty: {size} bytes");
}

#[test]
#[ignore]
fn dev_builds_refuse_to_replace_themselves() {
    let error = danmo_work_native::updater::apply(std::path::Path::new("/tmp/danmo-missing.zip"))
        .expect_err("a dev build has no .app bundle to replace");
    assert!(!error.is_empty());
}

#[test]
#[ignore]
fn fetches_the_public_manifest() {
    // Network smoke: exercises https (rustls) against the real release endpoints.
    match danmo_work_native::updater::check() {
        Ok(found) => println!("manifest ok: {found:?}"),
        Err(error) => panic!("manifest fetch failed: {error}"),
    }
}
