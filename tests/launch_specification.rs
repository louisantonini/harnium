use harnium::harnesses::HARNESSES;
use std::path::Path;

#[test]
fn launch_preserves_directory_arguments_and_handoff_identity() {
    // Preparation must be possible on a different machine from the target.
    let ctl = Path::new("/a missing directory/harnctl");
    let working = Path::new("/project with spaces");
    for harness in HARNESSES {
        let args = ["--model", "custom", "--", "--other=a b"].map(String::from);
        let spec = harness.launch_specification(ctl, working, &args).unwrap();
        let command = spec.command();
        assert_eq!(command.get_program(), ctl);
        assert_eq!(command.get_current_dir(), Some(working));
        assert_eq!(command.get_envs().count(), 0);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                harness.name,
                "cli",
                "launch",
                "--model",
                "custom",
                "--",
                "--other=a b"
            ]
        );
        assert!(harness.launch_specification(ctl, working, &[]).is_ok());
        assert!(
            harness
                .launch_specification(ctl, working, &["--".into(), "x\0y".into()])
                .is_err()
        );
        assert!(
            harness
                .launch_specification(ctl, Path::new("/x\0y"), &[])
                .is_err()
        );
        assert!(
            harness
                .launch_specification(ctl, working, &["--model".into()])
                .is_err()
        );
        assert!(
            harness
                .launch_specification(ctl, working, &["--unknown".into()])
                .is_err()
        );
        assert!(
            harness
                .launch_specification(Path::new("harnctl"), working, &[])
                .is_err()
        );
        assert!(
            harness
                .launch_specification(ctl, Path::new("."), &[])
                .is_err()
        );
    }
}
