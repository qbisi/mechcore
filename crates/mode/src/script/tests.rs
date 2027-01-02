use super::*;
fn sources(entry: &str) -> BTreeMap<String, String> {
    BTreeMap::from([("mode.star".to_owned(), entry.to_owned())])
}

#[test]
fn rejects_invalid_module_graphs_and_syntax() {
    for entry in [
        "load('mode.star', 'foo')",
        "load('../pool.star', 'foo')",
        "load('absent.star', 'foo')",
        "def bad(",
        "open('file')",
    ] {
        assert!(Script::compile("test", &sources(entry)).is_err(), "{entry}");
    }
    let mut files = sources("initialize = None");
    files.insert("unused.star".into(), "x = 0".into());
    assert!(Script::compile("test", &files).is_err());
}
