#!/usr/bin/env python3
"""The sign-in realm limits password and one-time-code guessing (NFR-43, OEMR-1).

It fails when `podman/keycloak/pas-realm.json`:

1. does not set bruteForceProtected to true;
2. sets permanentLockout to true (anyone who knows a username could then lock that person out for good,
   staff included, until an administrator acts);
3. allows more than 10 failures before a wait (failureFactor), or fewer than 3;
4. has no growing wait (waitIncrementSeconds below 30) or caps it below 5 minutes (maxFailureWaitSeconds);
5. lacks the seeded `lockout` user (password `lockout`) that the browser test locks out: without it that test
   would pass because the password is unknown, not because guessing is limited.

The realm in the repository is a development realm; governance/mfa-plan.md says what a production realm
must set. --self-test checks the checker.
"""

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REALM = ROOT / "podman" / "keycloak" / "pas-realm.json"


def problems(realm: dict) -> list[str]:
    found = []
    if realm.get("bruteForceProtected") is not True:
        found.append("bruteForceProtected is not true: password and code guessing is unlimited")
    if realm.get("permanentLockout") is True:
        found.append("permanentLockout is true: a stranger could lock any account until an administrator acts")
    factor = realm.get("failureFactor")
    if not isinstance(factor, int) or not 3 <= factor <= 10:
        found.append(f"failureFactor is {factor!r}: it must be 3 to 10 failures before a wait")
    step = realm.get("waitIncrementSeconds")
    if not isinstance(step, int) or step < 30:
        found.append(f"waitIncrementSeconds is {step!r}: it must be at least 30")
    cap = realm.get("maxFailureWaitSeconds")
    if not isinstance(cap, int) or cap < 300:
        found.append(f"maxFailureWaitSeconds is {cap!r}: it must be at least 300")
    lockout = [u for u in realm.get("users", []) if u.get("username") == "lockout"]
    if not lockout or not any(c.get("value") == "lockout" for c in lockout[0].get("credentials", [])):
        found.append("the seeded lockout user (password lockout) is missing: the browser test would prove nothing")
    return found


def self_test() -> int:
    good = json.loads(REALM.read_text(encoding="utf-8"))
    assert problems(good) == [], problems(good)
    cases = {
        "missing": {k: v for k, v in good.items() if k != "bruteForceProtected"},
        "off": {**good, "bruteForceProtected": False},
        "permanent": {**good, "permanentLockout": True},
        "too many": {**good, "failureFactor": 30},
        "too few": {**good, "failureFactor": 1},
        "no growth": {**good, "waitIncrementSeconds": 0},
        "low cap": {**good, "maxFailureWaitSeconds": 60},
        "no lockout user": {**good, "users": [u for u in good["users"] if u["username"] != "lockout"]},
    }
    for name, realm in cases.items():
        assert len(problems(realm)) == 1, (name, problems(realm))
    print(f"check-realm self-test: {len(cases)} bad realms refused, the real one passes")
    return 0


def main() -> int:
    if "--self-test" in sys.argv[1:]:
        return self_test()
    found = problems(json.loads(REALM.read_text(encoding="utf-8")))
    for line in found:
        print(f"{REALM.relative_to(ROOT)}: {line}", file=sys.stderr)
    if found:
        return 1
    print("realm limits sign-in guessing")
    return 0


if __name__ == "__main__":
    sys.exit(main())
