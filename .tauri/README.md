# Update signing key

This folder contains the public key for update verification. The folder and the secrets keep the names
they had under Tauri; the key is the same one.

## Files

- `updater.key.pub` - Public key for verifying signed updates (safe to commit)

## Setup

The private key and password must be stored in GitHub Secrets:
- `TAURI_SIGNING_PRIVATE_KEY`
- `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`

**NEVER commit the private key!**

