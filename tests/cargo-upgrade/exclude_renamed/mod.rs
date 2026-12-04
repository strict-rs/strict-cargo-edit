use cargo_test_support::Project;
use cargo_test_support::compare::assert_ui;
use cargo_test_support::file;
use cargo_test_support::prelude::*;

use crate::CargoCommand;
use cargo_test_support::current_dir;

#[cargo_test]
fn case() {
    cargo_test_support::registry::init();
    crate::add_everything_registry_packages(false);
    cargo_test_support::registry::Package::new("toml_edit", "0.1.5").publish();
    for version in ["0.2.0", "1.0.0"] {
        cargo_test_support::registry::Package::new("regex", version).publish();
    }
    let project = Project::from_template(current_dir!().join("in"));
    let project_root = project.root();
    let cwd = &project_root;

    snapbox::cmd::Command::cargo_ui()
        .arg("upgrade")
        .args([
            "--exclude",
            "rx",
            "--verbose",
            "--verbose",
            "--incompatible",
        ])
        .current_dir(cwd)
        .assert()
        .success()
        .stdout_eq(file!["stdout.term.svg"])
        .stderr_eq(file!["stderr.term.svg"]);

    assert_ui().subset_matches(current_dir!().join("out"), &project_root);
}
