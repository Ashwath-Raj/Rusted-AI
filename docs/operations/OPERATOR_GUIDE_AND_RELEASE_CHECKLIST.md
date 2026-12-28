# RUSTED AI operator guide and release checklist

**Linux package 1.0.0 · 2026-12-21**
Governing decisions are [ADR-0001 through ADR-0007](../INDEX.md#architecture-decisions).

## Install and check

Use the [installation guide](../../setup.md) for the CPU download, model revisions, guest preparation and source builds. The archive starts a web interface at [127.0.0.1:8484](http://127.0.0.1:8484/). Native desktop and CUDA are source options. The installation runs as the local user. The separate host network step is for administrators.

```bash
"$HOME/.local/bin/rusted-ai" --version
"$HOME/.local/bin/rusted-ai" --check-config
"$HOME/.local/share/rusted-ai/releases/1.0.0/setup.sh" --check
```

Use the paths for your XDG configuration if they differ. The first two checks do not prove the agent can execute tasks. Check `/health` for VM readiness and live display status. Inference can load lazily. After startup, run the read-back example in the setup guide and inspect the trace before relying on a guest.

## Trust boundaries

- Use a dedicated single-user workstation. The server binds to loopback and uses session, Host, Origin and CSRF controls. Do not proxy the application or the loopback display to a network.
- SSH uses the guest's pinned Ed25519 host key and a per-installation identity. Transfer the public provisioning disc only. Keep the private key outside the guest.
- The private management interface is `rustedtap0`. The host is `169.254.42.1`, guest `169.254.42.2`. No port forwarding or host-folder mounts are needed.
- Keep `network_egress_enabled = false` and `require_guest_write_approval = true`. The first setting disables the persistent network mode. A reviewed task can still request temporary internet access. The second setting applies to the guest file-write tool. Review GUI and other tool actions separately.
- The host firewall helper uses a dedicated nftables table. Approval selects the current default IPv4 interface. The helper blocks new guest-to-host connections and common local address ranges. A custom network with public internal address space or multiple default routes requires separate review. Existing host firewall policies can still prevent traffic.
- Grant only the intended workspace. The broker stages copies and checks returned changes against the approved manifest. Review copy-back before committing any changes to a project.
- For the full threat model and release security tests see [THREAT_MODEL.md](../security/THREAT_MODEL.md).

## State, shutdown and recovery

The installed launcher's working directory defaults to `~/.local/state/rusted-ai`. Relative storage paths refer to this directory. Keep `data/`, `artifacts/`, `state/vm-runtime/` and `state/workspace-backups/` private. Screenshots can capture personal data. Review diagnostic material before sharing it.

Wait for a terminal task state. Check the output and save anything you need through an approved transfer before shutting down. Press Ctrl+C. Allow the supervisor to close the guest and QMP socket. The disposable snapshot will be discarded. The base image remains separate. Back up the stopped SQLite database together with any journal files, artifacts, profile and identity. Never reuse an identity from someone else's package.

After interruption, inspect the task history and workspace before repeating a write. If egress status is unexpected, stop issuing tasks, run `sudo -n /usr/local/sbin/rusted-ai-egress-ctl deny` and investigate the helper and routes. A model computation already in progress can take time to return during cancellation.

## Remove the optional host network

Only remove resources created by your installation. Stop all instances first. Confirm that no guest uses the TAP. For an installation that created these exact names, an administrator can use the commands below. Skip resources that have already disappeared after reboot.

```bash
sudo /usr/local/sbin/rusted-ai-egress-ctl deny
sudo ip tuntap del dev rustedtap0 mode tap
sudo nft delete table inet rusted_ai_egress
sudo rm -- /etc/sudoers.d/rusted-ai-egress
sudo rm -- /usr/local/sbin/rusted-ai-egress-ctl
```

Review the forwarding setting on the previous uplink against your pre-installation configuration. The helper does not globally reset routing or the host firewall. Keep user data and SSH keys until you have decided what to retain.

## Release checklist for maintainers

Record evidence for each candidate and machine in [project status](../PROJECT_STATUS.md). A version number does not certify completion of the [M6 exit criteria](../ROADMAP.md#m6--reliability-and-security-validation).

1. Review the working tree and all commits intended for publication. Exclude user profiles, model files, VM disks, logs, captures, local absolute paths and credentials. Check that the intended version is available on the remote.
2. Update the workspace version, the lockfile, [README](../../README.md), [setup](../../setup.md) and [release notes](../../CHANGELOG.md). Confirm the runtime and projector selection against ADR-0002 and the locked SDK revision.
3. Run the Rust quality gates below, the [security gates](../security/THREAT_MODEL.md#9-security-test-gates) and the relevant [model and guest tests](../engineering/TESTING_STRATEGY.md). Record separately which opt-in checks ran. The administrator firewall test requires a host permitting isolated user and network namespaces.
4. Build in a clean target directory. For Ubuntu 24.04 compatibility build on that baseline or supply the trusted baseline libm linker directory as `RUSTED_LINK_LIBDIR`. Confirm dynamic dependencies, minimum symbol versions, version output and an actual first launch on the claimed runtime. Review third-party notices.
5. Test installation under an empty HOME, an upgrade preserving config, corrupt files, a non-loopback profile, the guest ISO contents, disk registration, shutdown and restart. The installer smoke uses a throwaway empty QCOW2 and never starts that disk.
6. Review the archive inventory and checksums. Tag the tested commit. Upload the archive, checksum, generated `install.sh` and `setup.md` to a draft release, compare all four downloads, publish, then run the public installer in a clean profile. Keep limitations visible in release notes. Report live acceptance on the actual build separately from earlier workstation runs.

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked -j1
cargo clippy --workspace --all-targets --locked -j1 -- -D warnings
cargo test --workspace --locked -j1
git diff --check
shellcheck setup.sh packaging/rusted-ai packaging/install.sh.in scripts/{package-linux,test-linux-package,install-guest,setup-host-tap-and-firewall,test-host-egress}.sh scripts/rusted-ai-egress-ctl
./scripts/test-host-egress.sh
./scripts/package-linux.sh
./scripts/test-linux-package.sh dist/rusted-ai-1.0.0-linux-x86_64.tar.gz
```

## Project preview checks

Use the [Projects walkthrough](../../PROJECTS.md) for grant setup, manual sign-in, local and connected operation, export and recovery. Current source and guest helpers must be deployed together. An older egress helper may lack timed leases. Reprovision the dedicated TAP and firewall using the reviewed host scripts before connected use. Keep persistent egress disabled. Confirm denial before opening the guest browser and again after any approved network action. If a check fails, stop the guest and inspect host firewall state.

Before promoting a release with connected work enabled, record the following evidence with synthetic, non-sensitive data.

- Complete the local file-only example in a clean installation and reopen the project after a restart.
- Run the isolation, disk-pressure, Git and cancellation checks in the [testing strategy](../engineering/TESTING_STRATEGY.md). Verify the intended guest account cannot administer the guest.
- With a dedicated manually authenticated test account, inspect the correct existing conversation, then try a new one. Review each external send separately. Check the attachment, generated ZIP, tree, repair diff, actual failing and passing commands and the same visible thread. Exercise a restart. Never bypass an account challenge.
- Confirm the host transfer preserves untracked files and rejects a concurrent edit. Open the exported summary and the source ZIP. Delete only the dedicated test project.
- Keep optional application and messaging submission disabled for any untested destination. Use dedicated consenting test recipients and explicit per-action approval. Record no credentials or raw personal data in release evidence.
- Review the [model trial results](../V2_MODEL_TRIALS.md). A candidate load does not establish task quality. Keep failed roles out of production routing.

A preview built with `RUSTED_PACKAGE_OUT` can be tested separately from `dist/`. Use `scripts/test-linux-package.sh` with the resulting archive. An existing installation with the same version and a different digest is protected from replacement. Use a separate test home or a source build until a new release version is assigned.
