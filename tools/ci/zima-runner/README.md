# zima Linux runner

Two ephemeral self-hosted runner slots on zima (i5-1235U, 12 threads, 15 GB, KVM + PKU),
registered on this repository with labels `self-hosted, linux, x64, kvm, pku, sexos-zima`.

Each slot (`sexos-runner@1`, `sexos-runner@2`) runs as the unprivileged `ghrunner` user and
loops: mint a registration token, start a fresh rootless podman container from
`localhost/sexos-runner` (Ubuntu 24.04, close to `ubuntu-latest`), run exactly one job
(`--ephemeral`), delete the container. Nothing survives between jobs except GitHub's caches.
Each container gets `/dev/kvm`, 5 CPUs and 6 GB (no swap).

## Which jobs use it

`ci.yml` routes Host regressions, truth, the LLVM cross-build, the wild linker and the
lossless encoder proof here when the repo variable `SEXOS_LINUX_RUNNER` is `on`, only for
pushes, merge queue, schedules and pull requests from branches of this repository. Pull
requests from forks always use GitHub-hosted runners (the repo is public). `SEXOS_MAC_RUNNER`
wins if both are on.

## Install (root on zima)

    useradd -m ghrunner; usermod -aG kvm ghrunner; loginctl enable-linger ghrunner
    install -d -o root -g ghrunner -m 750 /etc/sexos-runner
    install -m 644 runner.env /etc/sexos-runner/
    install -m 755 sexos-runner-slot /usr/local/bin/
    install -m 644 sexos-runner@.service /etc/systemd/system/
    install -d -o ghrunner ~ghrunner/image; cp Containerfile entrypoint.sh ~ghrunner/image/
    runuser -l ghrunner -c 'cd ~/image && podman build -t localhost/sexos-runner:latest .'
    # fine-grained token, repository access: this repo only, permission Administration: read and write
    install -o root -g ghrunner -m 640 /dev/stdin /etc/sexos-runner/pat   # paste token, Ctrl-D
    systemctl daemon-reload; systemctl enable --now sexos-runner@1 sexos-runner@2

Logs: `journalctl -u sexos-runner@1 -f`. Stop: `systemctl disable --now sexos-runner@{1,2}`.
