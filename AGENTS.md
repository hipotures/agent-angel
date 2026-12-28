# Git workflow

- After each completed cycle of changes, commit and push to the current branch's upstream. Never force-push. If a push is rejected, stop and report.
- Create a release tag and increment the workspace patch version only for changes that affect the Hub image (Hub code, embedded web assets, runtime dependencies, or container build). Update `Cargo.toml` and `Cargo.lock`, include the version bump in the release commit, and push the commit and matching annotated `vX.Y.Z` tag together. Do this without waiting for a separate request.
- For changes limited to the CLI, node, skills, tests, or documentation that have no effect on the Hub image, commit and push without changing the workspace version or creating a release tag.
- For a Hub release, once the push succeeds, report the release tag to the user and finish. Do not wait for the image build or publication unless the user explicitly asks.

# Skill versioning

- Whenever you edit the body of `skills/a2/SKILL.md`, bump the YAML frontmatter `version` field to `"YYYY-MM-DD.N (<body-sha8>)"` (increment `N` for multiple changes on the same UTC date; reset to `1` on a new date).
- `<body-sha8>` is the first 8 lowercase hex characters of SHA-256 over the markdown body strictly after the closing `---` line of the YAML frontmatter (changing `version:` itself does not change this hash):
  `awk 'BEGIN{fm=0} fm<2 && $0=="---"{fm++; next} fm>=2{print}' skills/a2/SKILL.md | sha256sum | cut -c1-8`
- `angel-cli` unit tests verify that the declared hash in `version` matches the actual body hash.
- Enable the auto-bump hook once per clone with `git config core.hooksPath .githooks` (`.githooks/pre-commit` updates `version` and re-stages `skills/*/SKILL.md` automatically when the body hash changes).
