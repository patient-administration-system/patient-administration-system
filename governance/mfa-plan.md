# Multi-factor authentication plan (DTAC-5)

**Rule:** a staff member or an administrator signs in with a password **and** a one-time code. A patient signs in with a password alone.

## How it is enforced

The `pas` realm (`podman/keycloak/pas-realm.json`) uses its own browser flow, `browser-mfa`:

1. an existing session cookie is enough (so a person is not asked again on every page);
2. otherwise the username and password form, and then a **conditional** step: *if the user holds the `staff` role, require the one-time-code form*. Administrators hold `staff` as well as `admin`, so one rule covers both.

A staff account that has no authenticator yet is walked through enrolling one at its first sign-in (Keycloak's own "configure authenticator" step), so a new member of staff cannot skip it. Nothing in the PAS or the UI can switch the rule off: it is decided by the identity provider before a token exists.

## What the test proves

`sign-in.spec.ts` ("staff and administrators must give a one-time code as well as a password; patients are not asked"):

- an administrator who gives only a password is stopped at the code step, and a wrong code is refused with no session on the UI;
- the right code signs in;
- a patient signs in by password alone and is never shown a code field.

The seeded administrator has a development authenticator secret (`JBSWY3DPEHPK3PXP`), and the browser tests generate its code (`tests/e2e/support/totp.ts`, checked against the RFC 6238 test vectors).

## What must be different in production

The file is a **development** realm. A production realm must:

- not carry the seeded secret or the seeded users at all: staff enrol their own authenticator;
- leave `otpPolicyCodeReusable` **false** (the development realm sets it true only so that many browser tests can sign in within one 30-second step);
- decide which authenticators are acceptable (an authenticator app, or a hardware key through WebAuthn as a stronger second factor) and how a lost authenticator is recovered (an identity check by a second administrator, recorded), because "reset my second factor" is the usual way in for an attacker;
- keep at least two administrators able to recover each other.

## Guessing is limited (NFR-43, OEMR-1)

A second factor does not stop guessing by itself: a six-digit code has a million values. The realm turns on Keycloak's brute-force detection:

- after **5** failures (`failureFactor`) for one account, that account is refused for **60 seconds**, growing by 60 seconds for each further run of failures (`waitIncrementSeconds`) up to **15 minutes** (`maxFailureWaitSeconds`); failures are forgotten after 12 hours (`maxDeltaTimeSeconds`) or at a successful sign-in;
- two failures within a second lock for a minute (`quickLoginCheckMilliSeconds`, `minimumQuickLoginWaitSeconds`);
- the lock is **never permanent** (`permanentLockout: false`, `maxTemporaryLockouts: 0`): a permanent lock would let anyone who knows a username lock a member of staff out until an administrator acts;
- a locked account sees the same message as a wrong password, so the form does not confirm that an account exists.

`scripts/check-realm.py` fails the docs job if the realm loses any of this, and `sign-in.spec.ts` proves the right password is refused after five wrong ones (using a seeded `lockout` user that no other test uses). **A production realm must set the same**, and its operators should watch Keycloak's `LOGIN_ERROR` events: the lock is per account, so guessing spread across many accounts from one address is not stopped by it and needs a rate limit in front of the identity provider.

## Not covered

- Patients are not asked for a second factor. Their portal shows the secure messages and appointments of one person and is gated by identity proofing (DTAC-9) instead; if a deploying organisation wants more, a digital identity scheme that proves identity and asks for a second factor provides it.
- A service account (the UI's server to the API) uses a signed token, not a password: see `operations/deployment.md`.
