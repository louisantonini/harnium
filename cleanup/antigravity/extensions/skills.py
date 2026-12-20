"""Check the native /skills process and workspace lifetime."""
MEMBERS = ["extensions.skill.discover"]
REQUIRES = ["account"]

import secrets
from context_fixture import check

check(["extensions", "skill", "discover"], " --print /skills", skill="probe-" + secrets.token_hex(5))
