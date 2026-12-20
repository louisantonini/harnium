"""Exercise Query controls before and between turns."""
MEMBERS = ["session.query", "skills.reload", "settings.apply"]
REQUIRES = ["sdk"]

import sys
from query_fixture import exercise

exercise(sys.argv[3])
