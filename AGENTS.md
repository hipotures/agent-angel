# Git workflow

- After each completed cycle of changes, commit and push to the current branch's upstream. Never force-push. If a push is rejected, stop and report.
- Create a release tag and increment the workspace patch version only for changes that affect the Hub image (Hub code, embedded web assets, runtime dependencies, or container build). Update `Cargo.toml` and `Cargo.lock`, include the version bump in the release commit, and push the commit and matching annotated `vX.Y.Z` tag together. Do this without waiting for a separate request.
- For changes limited to the CLI, node, skills, tests, or documentation that have no effect on the Hub image, commit and push without changing the workspace version or creating a release tag.
- For a Hub release, once the push succeeds, report the release tag to the user and finish. Do not wait for the image build or publication unless the user explicitly asks.
