# The repository moves to the Xaebia organization

xirtus/sexos is transferred to **Xaebia/sexos** (GitHub organization on the Team
plan: 60 concurrent hosted Actions jobs instead of 20). The repo stays public, so
Actions minutes stay free. GitHub redirects the old URLs, git remotes and API
paths; never create a new repo named xirtus/sexos, which would break the redirect.

Changed to the new name: the OTA feed defaults (Tatami updater, Spindle `update`),
the README release links, the Mac self-hosted runner supervisor (`REPO`) and its
README, `tools/x17_release.py`, the CLAP plugin URLs, the live browser-sites gate
URL and the Polyamour mirror README. Dated handoff and ledger notes keep the old
name as history. Workflows already use `github.repository`, so they need no edit.

Other repos (sexlife, Splicy, zebra, vegavis, ...) stay under xirtus for now;
their README links to xirtus/sexos follow the redirect.
