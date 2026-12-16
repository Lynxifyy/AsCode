use ascode_testing::{
    command_for, discover, go_tests, jest_tests, junit_tests, parse_output, python_tests,
    rust_tests, scan_file, Framework, Outcome,
};

#[test]
fn rust_attributes_and_async_tests() {
    let text = r#"
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_numbers() {
        assert_eq!(add(1, 2), 3);
    }

    #[tokio::test]
    async fn fetches() {}

    #[test]
    #[ignore]
    fn slow() {}

    fn helper() {}
}
"#;
    let names: Vec<String> = rust_tests(text).into_iter().map(|item| item.name).collect();
    assert_eq!(names, vec!["adds_numbers", "fetches", "slow"]);
}

#[test]
fn python_plain_and_testcase_methods() {
    let text = r#"
import unittest

def test_module_level():
    pass

def helper():
    pass

class TestThing(unittest.TestCase):
    def test_method(self):
        pass

    def setUp(self):
        pass

def test_after_class():
    pass
"#;
    let names: Vec<String> = python_tests(text)
        .into_iter()
        .map(|item| item.name)
        .collect();
    assert_eq!(
        names,
        vec![
            "test_module_level",
            "test_method",
            "setUp",
            "test_after_class"
        ]
    );
}

#[test]
fn jest_and_go_and_junit() {
    let js = r#"
describe("list", () => {
  it("renders rows", () => {});
  test('handles clicks', () => {});
  it.each([1, 2])("skips templated names %s", () => {});
});
"#;
    let names: Vec<String> = jest_tests(js).into_iter().map(|item| item.name).collect();
    assert_eq!(names, vec!["renders rows", "handles clicks"]);

    let go = "package x\n\nfunc TestAdd(t *testing.T) {}\nfunc TestSub(t *testing.T) {}\nfunc helper() {}\n";
    let names: Vec<String> = go_tests(go).into_iter().map(|item| item.name).collect();
    assert_eq!(names, vec!["TestAdd", "TestSub"]);

    let java =
        "public class FooTest {\n  @Test\n  public void addsNumbers() {}\n  void helper() {}\n}\n";
    let names: Vec<String> = junit_tests(java)
        .into_iter()
        .map(|item| item.name)
        .collect();
    assert_eq!(names, vec!["addsNumbers"]);
}

#[test]
fn discovery_walks_a_workspace() {
    let root = std::env::temp_dir().join(format!("ascode-tests-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("tests")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "#[test]\nfn one() {}\n").unwrap();
    std::fs::write(root.join("tests/it.rs"), "#[test]\nfn integration() {}\n").unwrap();
    std::fs::write(root.join("tests/notes.txt"), "no tests here").unwrap();

    let suites = discover(&root, 500);
    let names: Vec<String> = suites.iter().map(|suite| suite.relative.clone()).collect();
    assert_eq!(names, vec!["src/lib.rs", "tests/it.rs"]);

    let suite = scan_file(&root, &root.join("src/lib.rs")).unwrap();
    assert_eq!(suite.framework, Framework::Cargo);
    assert_eq!(suite.items.len(), 1);

    let command = command_for(&root, Some(&suite)).unwrap();
    assert_eq!(command.program, "cargo");
    assert!(command.args.iter().any(|arg| arg == "test"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cargo_integration_files_use_the_binary_name() {
    let root = std::env::temp_dir().join(format!("ascode-tests-int-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("tests")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    let file = root.join("tests/wiring.rs");
    std::fs::write(&file, "#[test]\nfn a() {}\n").unwrap();
    let suite = scan_file(&root, &file).unwrap();
    let command = command_for(&root, Some(&suite)).unwrap();
    let args = command.args.join(" ");
    assert!(args.contains("--test wiring"), "{args}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn runner_output_is_parsed_per_framework() {
    let cargo =
        "test tests::one ... ok\ntest tests::two ... FAILED\ntest tests::three ... ignored\n";
    let results = parse_output(Framework::Cargo, cargo);
    assert_eq!(results.len(), 3);
    assert_eq!(results[1].outcome, Outcome::Failed);
    assert_eq!(results[2].outcome, Outcome::Ignored);

    let pytest = "tests/test_x.py::test_a PASSED\ntests/test_x.py::test_b FAILED\n";
    let results = parse_output(Framework::Pytest, pytest);
    assert_eq!(results[0].name, "test_a");
    assert_eq!(results[1].outcome, Outcome::Failed);

    let jest = "  ✓ renders rows (12 ms)\n  ✕ handles clicks (4 ms)\n";
    let results = parse_output(Framework::Jest, jest);
    assert_eq!(results[0].name, "renders rows");
    assert_eq!(results[1].outcome, Outcome::Failed);

    let go = "--- PASS: TestAdd (0.00s)\n--- FAIL: TestSub (0.00s)\n";
    let results = parse_output(Framework::Go, go);
    assert_eq!(results.len(), 2);
    assert_eq!(results[1].name, "TestSub");
}
