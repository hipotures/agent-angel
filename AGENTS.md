# Git workflow

- After each completed cycle of changes, commit and push to the current branch's upstream. Never force-push. If a push is rejected, stop and report.
- For every completed change to the application or its container build, increment the workspace patch version in `Cargo.toml` and update `Cargo.lock`. Include the version bump in the release commit, create a matching annotated `vX.Y.Z` Git tag, and push the commit and tag together. Do this as part of completing the change, without waiting for a separate request.
- The push triggers the image build and publication workflow. Once the push succeeds, report the release tag to the user and finish. Do not wait for the image build or publication unless the user explicitly asks.
