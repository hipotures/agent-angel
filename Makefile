.PHONY: install install-local
install:
	git pull --ff-only
	$(MAKE) install-local

install-local:
	cargo run --locked --release -p angel-cli --bin a2 -- install --yes --defer $(if $(HUB_URL),--hub-url "$(HUB_URL)")
	@if ! systemctl --user is-active --quiet angeld-update.service; then \
		echo && "$$HOME/.local/bin/a2" doctor && echo && \
		echo 'Run a2 --skill to read the agent instructions.'; \
	fi
