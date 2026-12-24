//! Tests des Testbaums (#369).

use super::super::{Kind, Prog, Role, Step};
use super::*;

fn t(tool: TestTool, args: &[&str]) -> Target {
    let mut t = Target::new(Kind::File, Role::Test, ".", "all", Path::new("p/x"), vec![Step::new(Prog::tool("x"), args, Path::new("p"))]);
    t.test = Some(tool);
    t
}
fn c(suite: &str, name: &str, file: Option<&str>) -> Case {
    Case { suite: suite.into(), name: name.into(), file: file.map(Into::into), ..Default::default() }
}
fn args(t: Option<Target>) -> Vec<String> {
    t.unwrap().steps[0].args.iter().map(|a| if let Arg::Text(s) = a { s.clone() } else { String::new() }).collect()
}
fn names(v: &[Case]) -> Vec<String> {
    v.iter().map(|c| format!("{}|{}|{}", c.suite, c.name, c.line.unwrap_or(0))).collect()
}

#[test]
fn single_tests_are_addressed_exactly() {
    assert_eq!(args(only(&t(TestTool::Cargo, &["test"]), &[&c("src/lib.rs", "a::b", None)])), ["test", "--", "--exact", "a::b"]);
    assert_eq!(args(only(&t(TestTool::Go, &["test", "-v", "./..."]), &[&c("", "TestA/x.y (1)", Some("cmd/a_test.go"))])), ["test", "-v", "-run", r"^TestA$/^x\.y \(1\)$", "./cmd"]);
    assert_eq!(args(only(&t(TestTool::Pytest, &["-m", "pytest"]), &[&c("tests.test_a.TestX", "test_b[1-a b]", None)])), ["-m", "pytest", "tests/test_a.py::TestX::test_b[1-a b]"]);
    assert_eq!(args(only(&t(TestTool::Vitest, &["run"]), &[&c("src/a.test.ts", "grp > adds (2)", None)])), ["run", "src/a.test.ts", "-t", r"^grp adds \(2\)$"]);
    assert_eq!(args(only(&t(TestTool::Jest, &[]), &[&c("grp", "x|y", Some("/p/a.test.js"))])), [r"\/p\/a\.test\.js", "-t", r"^grp x\|y$"]);
    assert_eq!(args(only(&t(TestTool::Dotnet, &["test"]), &[&c("N.C", "M(a: 1)", None)])), ["test", "--filter", "FullyQualifiedName=N.C.M"]);
    assert_eq!(args(only(&t(TestTool::Phpunit, &[]), &[&c("N\\CTest", "testA with data set \"x\"", None)])), ["--filter", "/::testA( with data set .*)?$/"]);
    assert_eq!(args(only(&t(TestTool::Maven, &["test"]), &[&c("p.CTest", "a(int)[1]", None)])), ["test", "-Dtest=p.CTest#a"]);
    assert_eq!(args(only(&t(TestTool::Gradle, &["test"]), &[&c("p.CTest", "a()", None)])), ["test", "--tests", "p.CTest.a"]);
    assert_eq!(args(only(&t(TestTool::Ctest, &[]), &[&c("", "a+b", None)])), ["-R", r"^a\+b$"]);
    assert!(only(&t(TestTool::Cargo, &[]), &[&c("", "a\nb", None)]).is_none());
    assert!(only(&t(TestTool::Cargo, &[]), &[]).is_none());
}

#[test]
fn failed_tests_can_be_repeated_together() {
    let (a, b) = (c("p.A", "x", None), c("p.B", "y", None));
    let r = |tool| args(only(&t(tool, &[]), &[&a, &b, &a]));
    assert_eq!(r(TestTool::Cargo), ["--", "--exact", "x", "y"]);
    assert_eq!(r(TestTool::Go), ["-run", "^(x|y)$"]);
    assert_eq!(r(TestTool::Dotnet), ["--filter", "FullyQualifiedName=p.A.x|FullyQualifiedName=p.B.y"]);
    assert_eq!(r(TestTool::Maven), ["-Dtest=p.A#x,p.B#y"]);
    assert_eq!(r(TestTool::Gradle), ["--tests", "p.A.x", "--tests", "p.B.y"]);
    assert_eq!(only(&t(TestTool::Cargo, &[]), &[&a, &b]).unwrap().name, "all ×2");
}

#[test]
fn finds_tests_in_source_text() {
    let rs = "#[test]\nfn top() {}\nmod tests {\n    use super::*;\n    #[tokio::test]\n    async fn inner() { if x { } }\n    fn helper() {}\n}\n#[test]\n#[ignore]\nfn last() {}\n";
    assert_eq!(names(&find_in(TestTool::Cargo, "src/a/mod.rs", rs)), ["|a::top|2", "|a::tests::inner|6", "|a::last|11"]);
    assert_eq!(names(&find_in(TestTool::Cargo, "tests/it.rs", "#[test]\nfn x() {}")), ["|x|2"]);
    assert_eq!(names(&find_in(TestTool::Pytest, "tests/test_a.py", "class TestX:\n    def test_a(self): pass\n    def helper(self): pass\nasync def test_b(): pass\n")), ["tests.test_a.TestX|test_a|2", "tests.test_a|test_b|4"]);
    assert_eq!(names(&find_in(TestTool::Go, "a_test.go", "func TestMain(m *testing.M) {}\nfunc TestA(t *testing.T) {}")), ["|TestA|2"]);
    let js = "describe('grp', () => {\n  it(\"it's\", () => {})\n  describe('in', () => {\n    test.only('b', f)\n  })\n})\ntest(`c`, f)\n";
    assert_eq!(names(&find_in(TestTool::Vitest, "a.test.ts", js)), ["a.test.ts|grp > it's|2", "a.test.ts|grp > in > b|4", "a.test.ts|c|7"]);
    assert_eq!(names(&find_in(TestTool::Jest, "a.test.ts", js))[1], "grp in|b|4");
    assert_eq!(names(&find_in(TestTool::Dotnet, "T.cs", "namespace N.M;\npublic class C {\n  [Theory]\n  [InlineData(1)]\n  public async Task Works(int a) {}\n  void Not() {}\n}")), ["N.M.C|Works|5"]);
    assert_eq!(names(&find_in(TestTool::Maven, "src/test/java/CTest.java", "package p;\nclass CTest {\n  @Test\n  void a() {}\n}")), ["p.CTest|a|4"]);
    assert_eq!(names(&find_in(TestTool::Phpunit, "CTest.php", "namespace N\\M;\nfinal class CTest extends TestCase {\n  public function testA(): void {}\n}")), ["N\\M\\CTest|testA|3"]);
}

#[test]
fn cursor_and_merge() {
    let v = find_in(TestTool::Go, "a_test.go", "func TestA(t *testing.T) {\n}\n\nfunc TestB(t *testing.T) {\n}\n");
    assert_eq!(at_line(&v, 2).unwrap().name, "TestA");
    assert_eq!(at_line(&v, 5).unwrap().name, "TestB");
    assert!(at_line(&v[1..], 1).is_none());
    let mut tree = v.clone();
    let res = Results { cases: vec![Case { status: Status::Failed, ..c("example.com/x", "TestB", None) }], truncated: false };
    merge(&mut tree, &res, false);
    assert_eq!((tree.len(), tree[0].status, tree[1].status, tree[1].line), (2, Status::Unknown, Status::Failed, Some(4)));
    merge(&mut tree, &res, true);
    assert_eq!(tree.len(), 1);
}
