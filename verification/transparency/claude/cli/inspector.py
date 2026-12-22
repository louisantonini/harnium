from verification.fixtures.claude.launch_fixture import compare_launch

MEMBERS = ["launch.inspect-socket"]


if __name__ == "__main__":
    compare_launch(inspect=True)
