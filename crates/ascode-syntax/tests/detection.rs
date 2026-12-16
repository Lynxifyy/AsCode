use ascode_syntax::{detect, detect_content, DetectionSource, LanguageId};

fn id(path: Option<&str>, text: &str) -> LanguageId {
    detect(path, text).id
}

#[test]
fn extension_beats_content() {
    let html = "<!doctype html><html><body><script>let a = 1</script></body></html>";
    assert_eq!(id(Some("/tmp/page.html"), html), LanguageId::Html);
    assert_eq!(
        id(Some("a.rs"), "#include <stdio.h>\nint main(){}"),
        LanguageId::Rust
    );
}

#[test]
fn new_extensions_are_recognised() {
    assert_eq!(id(Some("main.c"), ""), LanguageId::C);
    assert_eq!(id(Some("main.cpp"), ""), LanguageId::Cpp);
    assert_eq!(id(Some("main.go"), ""), LanguageId::Go);
    assert_eq!(id(Some("Main.java"), ""), LanguageId::Java);
    assert_eq!(id(Some("ci.yml"), ""), LanguageId::Yaml);
    assert_eq!(id(Some("layout.xml"), ""), LanguageId::Xml);
    assert_eq!(id(Some("query.sql"), ""), LanguageId::Sql);
    assert_eq!(id(Some("Cargo.lock"), ""), LanguageId::Toml);
    assert_eq!(id(Some("Dockerfile"), ""), LanguageId::Shell);
}

#[test]
fn shebangs_are_signatures() {
    let detection = detect_content("#!/usr/bin/env python3\nprint(1)\n");
    assert_eq!(detection.id, LanguageId::Python);
    assert!(detection.is_confident());
    assert_eq!(
        detection.source,
        DetectionSource::Signature("#!/usr/bin/env python")
    );
    assert_eq!(
        detect_content("#!/bin/bash\necho hi\n").id,
        LanguageId::Shell
    );
    assert_eq!(
        detect_content("#!/usr/bin/env node\nconsole.log(1)\n").id,
        LanguageId::JavaScript
    );
}

#[test]
fn markup_signatures() {
    assert_eq!(
        detect_content("<?xml version=\"1.0\"?>\n<root/>\n").id,
        LanguageId::Xml
    );
    assert_eq!(
        detect_content("<!DOCTYPE html>\n<html></html>").id,
        LanguageId::Html
    );
    assert_eq!(detect_content("<svg><rect/></svg>").id, LanguageId::Xml);
}

#[test]
fn untitled_rust_and_python_are_guessed() {
    let rust =
        "use std::io;\n\nfn main() {\n    let mut total = 0;\n    println!(\"{total}\");\n}\n";
    assert_eq!(id(None, rust), LanguageId::Rust);

    let python =
        "import os\n\ndef main():\n    print('hi')\n\nif __name__ == '__main__':\n    main()\n";
    assert_eq!(id(None, python), LanguageId::Python);

    let go = "package main\n\nimport \"fmt\"\n\nfunc main() {\n\tx := 1\n\tfmt.Println(x)\n}\n";
    assert_eq!(id(None, go), LanguageId::Go);
}

#[test]
fn untitled_web_files_are_guessed() {
    let css = ".title {\n  color: red;\n  margin: 4px;\n}\n";
    assert_eq!(id(None, css), LanguageId::Css);

    let js = "const fs = require('fs');\nfunction load() { return fs.readFileSync('x'); }\nconsole.log(load());\n";
    assert_eq!(id(None, js), LanguageId::JavaScript);

    let ts = "interface User {\n  name: string;\n  age: number;\n}\nexport const u: User = { name: 'a', age: 1 };\n";
    assert_eq!(id(None, ts), LanguageId::TypeScript);

    let sql = "SELECT id, name FROM users WHERE age > 18 ORDER BY name";
    assert_eq!(id(None, sql), LanguageId::Sql);
}

#[test]
fn config_formats_are_guessed() {
    let json = "{\n  \"name\": \"ascode\",\n  \"private\": true,\n  \"count\": null\n}\n";
    assert_eq!(id(None, json), LanguageId::Json);

    let yaml = "name: ascode\nversion: 1\nfiles:\n  - a.rs\n  - b.rs\n";
    assert_eq!(id(None, yaml), LanguageId::Yaml);

    let toml = "[package]\nname = \"ascode\"\nversion = \"0.2.1\"\n";
    assert_eq!(id(None, toml), LanguageId::Toml);
}

#[test]
fn empty_and_prose_stay_plain() {
    assert_eq!(id(None, ""), LanguageId::PlainText);
    assert_eq!(id(None, "   \n\n"), LanguageId::PlainText);
    assert_eq!(id(None, "just some words here"), LanguageId::PlainText);
}

#[test]
fn detection_explains_itself() {
    let extension = detect(Some("a.html"), "");
    assert_eq!(extension.explain(), "from the file extension");
    let content = detect(None, "fn main() { println!(\"hi\"); }");
    assert_eq!(content.explain(), "from the content");
    assert!(!detect(None, "").is_confident());
}
