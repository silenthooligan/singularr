# Security policy

## Supported versions

Singularr is in beta (0.x). The latest 0.x release receives security fixes. Older releases do not.

| Version | Supported |
|---|---|
| Latest 0.x | Yes |
| Older | No |

## Reporting a vulnerability

Report security problems privately through a
[GitHub security advisory](https://github.com/silenthooligan/singularr/security/advisories/new).
Describe the problem and the steps to reproduce it. Do not open a public issue for a security problem.

## Scope

- Use of the workspace or the API without the owner's sign-in or an API key with the right grant
- A key doing what its grants leave out, or making, widening or revoking a key
- Identity headers accepted from a peer outside `SINGULARR_TRUSTED_PROXY_IPS` or without the edge token
- A change made with the owner's sign-in from another site's page
- `/metrics` read without `SINGULARR_METRICS_TOKEN` while it is set
- A call to an integration that its adapter does not declare
- A declared action sent without write access
- Singularr Requests reading or changing data outside the views made for it
- Secrets (API keys, tokens, passwords) in logs, error messages or API responses
- Remote code execution or file access through data read from an integration

## Deployment

Run the workspace behind a reverse proxy that signs the owner in and sends the edge token (README,
Sign-in). Only that proxy should reach the workspace's port: the compose file publishes it on
`127.0.0.1`. Singularr Requests is the only part meant for viewers.

## Release images

From 0.2.0 on, every release image at `ghcr.io/silenthooligan/singularr` is signed with Sigstore
(keyless) and carries a build provenance attestation. Both are made by this repository's release
workflow at the release's tag. [README, Verify an image](../README.md#verify-an-image) has the commands
that check them. An image that fails either check was not built by this repository's release. Write
access to the repository is release access, and it stays with the owner; a tag ruleset keeps release
tags (`v*`) to the owner, and release immutability locks a published release. The release workflow
publishes a version once, and refuses a tag outside `main` and its maintenance line on a commit that
carries it ([Releases](../docs/releases.md)).
