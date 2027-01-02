use crate::support;

#[test]
fn incompatible_build_refuses_format_without_overwriting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("document.yaml");
    for (kind, field) in [
        ("layout", "game_build"),
        ("fight", "game_build"),
        ("match", "build"),
    ] {
        let source = format!("# keep this comment\nkind: {kind}\n{field}: 0.0.0.0.1\n");
        std::fs::write(&path, &source).unwrap();
        for expanded in [false, true] {
            let mut command = support::mechcore_cmd();
            command.arg("format").arg(&path).arg("--write");
            if expanded {
                command.arg("--expanded");
            }
            let output = command.output().unwrap();
            let message = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                !output.status.success() && message.contains("unsupported game build"),
                "{message}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
        }
    }
}
