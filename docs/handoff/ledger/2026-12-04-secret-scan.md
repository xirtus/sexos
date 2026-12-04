# 2026-12-04 GitHub secret scan: 29 findings, none live

GitHub's scan of Xaebia/sexos found 29 "secrets". All were checked against the full history (every blob):

- 8 Google API keys: inside saved YouTube/Google pages under evidence/pages/. They are Google's own public web-client keys, not ours. Nothing to rotate.
- 5 EC + 5 generic private keys: upstream embedded-tls test certificates (vendor/embedded-tls-0.19.0/tests/data) and our tests/fixtures/tls-controlled/*-PUBLIC-TEST-key.pem.
- 4 OpenSSH private keys: truncated or fake blocks in fuzz seeds, tests and the Settings migrator's example text.
- 6 basic auth + 1 bearer header: test strings (Aladdin:open sesame, admin:secret, alice:app-pass, user:supersecret, sx_live_secret_token_42, sk-ant-oat01-example-token).

OTA signing: the release private key (release.key / SEXOS_RELEASE_SECRET) was never committed. keys/release.pub differs from both "test only" seeds in tools/sexos-release and tools/sexpkg.

.github/secret_scanning.yml now skips the folders that hold only this test material.
