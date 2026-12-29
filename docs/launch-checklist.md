# Public launch checklist

The [licensing decision](adr/0012-licensing.md) covers Atoll's own work.
Review the pre-alpha source and any later binary release separately.

## In the source tree

- [x] Record the platform license in [LICENSE](../LICENSE). Include MIT
  and Apache-2.0 texts with each of the three [public libraries](architecture/crate-map.md).
- [x] Check the workspace and the three dependency trees with
  [cargo-deny](development/ci.md#fast-checks). Keep both options available
  to users of the libraries.
- [x] Explain the supported client, limits, build inputs and first login in the
  [README](../README.md) and [quickstart](guide/quickstart.md).
- [x] Add [contributing](../CONTRIBUTING.md), [conduct](../CODE_OF_CONDUCT.md),
  [governance](../GOVERNANCE.md) and [security](../SECURITY.md) policies,
  [issue forms](../.github/ISSUE_TEMPLATE/) and a [pull request template](../.github/pull_request_template.md).
- [x] Review all four [workflows](../.github/workflows/) for fork access,
  pinned actions and token permissions. Keep benchmarks manual and limit
  publishing rights to the draft release job.

## Repository owner

- [ ] Review the final tree, including vendored code, [patches](../vendor/PATCHES.md),
  [data notices](../vendor/pumpkin/assets/NOTICE.md), fonts, art, fixtures and
  screenshots. Check redistribution rights and remove private material,
  credentials, player data and local build output.
- [ ] Run [the source inventory check](development/ci.md#build-a-release-archive)
  with `cargo xtask source-inventory HEAD` on the final commit before publication.
  Review the content and rights of changed assets before updating pins.
  Inspect the [site pictures](development/site.md#for-developers) and
  [banner](../design/banner.md) even when the check passes. The inventory
  accepts these by path.
- [ ] Publish only the reviewed snapshot as a single initial commit on
  `main` at [the public repository](https://github.com/raphael-goetz/atoll).
  Check the author metadata, branch and tag list, issue tracker and visible
  project description. Do not tag a release for this step.
- [ ] Enable [private vulnerability reporting](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/configure-vulnerability-reporting/configure-for-a-repository).
  Verify that a non-maintainer can find **Report a vulnerability** under
  **Security → Advisories** and that the maintainer receives notifications.
  Check the public forms and their security instructions.
- [ ] Set the default workflow token to read-only, review fork approval
  settings and keep write tokens, secrets and self-hosted runners out of
  fork builds. Protect `main` and release tags. Check a fork pull request
  and confirm the intended jobs run with read-only permissions.
- [ ] From a fresh public clone, follow the quickstart, open Studio and join
  the lobby with Java Edition 26.4.1. Check the README links and both the
  animated and reduced-motion versions of the banner. For the repository's
  social preview, use [the 1280 × 640 image](../design/social.png).
  Run [CI](development/ci.md) and `cargo xtask docs` on the public revision.
- [ ] Update [status](STATUS.md) and [roadmap step 100](ROADMAP.md) with the
  checks actually completed. Keep [bot measurements](architecture/benchmarks.md#thirty-minutes)
  and [modeled costs](architecture/costs.md) distinct from community use.

## Before publishing binaries

**Publication is blocked.** Personal builds remain available.

- [ ] Resolve the [rights review](../vendor/pumpkin/assets/NOTICE.md) for
  converted Minecraft structures, language files, generated tables, conventional
  tags and Bedrock data. Record permission and attribution for each source or
  exclude it. Update the [inventory](../packaging/assets.toml) and tests together.
  Verify that unapproved inputs still stop publication.
  Run `cargo xtask dist --release` from the exact clean public revision.
  Never publish a personal `cargo xtask dist` archive or an image made from it.
- [ ] Pin the Minecraft version metadata and the expected server archive
  size and digest in the [Pumpkin build](../vendor/pumpkin/crates/pumpkin-data/build.rs).
  Check them before extraction. Verify cached files against the pin before
  reuse. Test a partial cache, a changed download and a missing or invalid
  `PUMPKIN_MINECRAFT_SERVER_JAR`. An explicit bad path must stop the build
  without downloading a replacement. Today the build trusts a directory's
  presence and can silently download if that path is missing.
- [ ] Review [known issues](STATUS.md#known-issues-and-follow-ups), including
  the outstanding [AI-044 release checks](requirements/ai.md#providers-cost-and-evaluation).
  Record unresolved risks and test results for the candidate.
- [ ] Choose a version, update release notes and verify the tag matches
  `Cargo.toml`. Run the [release workflow](development/ci.md#release-and-docs-workflows)
  in dry-run mode for all four targets first.
- [ ] Check the [inventory](../packaging/assets.toml), licenses, notices,
  checksums, systemd units and container smoke tests. Check `licenses/README.md`
  and `manifest.json` for Studio's `wgpu` and all four game components' use
  of `wit-bindgen`. Rebuild the binaries without Git from the
  matching source archive using `SOURCE.md`. Test installation, an upgrade
  and recovery from backup on clean hosts.
- [ ] Inspect the draft and publish the source, platform archives and
  checksums together. Update the download and version instructions in the
  README, quickstart and [installation guide](guide/installation.md).
