# Shared by the scripts here. A session's files live in ~/supervisor inside its container.
BOX_USER="${PANDORA_USER:-vscode}" # remoteUser in .devcontainer/devcontainer.json

in_box() { # session, shell code, args...: runs in the container, stdin passed through
  local session="$1" code="$2"; shift 2
  docker exec -i -u "$BOX_USER" "pandora-$session" sh -c "$code" sh "$@"
}

window_of() { # the tmux window pandora tagged as this session's Claude
  tmux list-windows -a -F '#{window_id} #{@pandora}' | awk -v s="$1" '$2 == s { print $1; exit }'
}
