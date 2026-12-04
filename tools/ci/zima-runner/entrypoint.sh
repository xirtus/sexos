#!/bin/bash
# Registers one ephemeral runner, runs exactly one job, exits. Inputs via env.
set -euo pipefail
[ -e /dev/kvm ] && sudo chmod a+rw /dev/kvm || true
cd /home/runner/actions-runner
./config.sh --unattended --ephemeral --disableupdate --replace \
  --url "https://github.com/${RUNNER_REPO}" --token "${RUNNER_TOKEN}" \
  --name "${RUNNER_NAME}" --labels "${RUNNER_LABELS}" --work _work
unset RUNNER_TOKEN
exec ./run.sh
