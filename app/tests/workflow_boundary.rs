//! Keep the Native workflow layer callable from a background job without a web adapter.
use std::path::Path;

fn check_sources(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            check_sources(&path);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let source = std::fs::read_to_string(&path).unwrap();
            let code = source
                .lines()
                .filter(|s| !s.trim_start().starts_with("//"))
                .flat_map(str::split_whitespace)
                .collect::<String>();
            for forbidden in [
                "axum::",
                "http::",
                "crate::api::",
                "crate::client::",
                "crate::front::",
                "singularr_ui::",
                "leptos::",
                "utoipa::path(",
                "AppState",
                "IntoResponse",
                "StatusCode",
                "HeaderMap",
            ] {
                assert!(
                    !code.contains(forbidden),
                    "{} imports {forbidden}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn native_operations_do_not_depend_on_routes_or_pages() {
    check_sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/workflows"));
}
