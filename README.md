# pandora

`pandora` runs Claude Code inside a throwaway devcontainer, with one tmux window for each session.

Each session gets:
- its own container, built from the project's `.devcontainer` config;
- a private Docker volume holding a fresh clone of the repo;
- its own Docker network.

Inside, Claude runs with `--dangerously-skip-permissions`. It can do anything in the container, but it cannot reach your host files.

```
pandora clone acme/widget     # sparse clone: only .devcontainer/ is checked out
cd widget
pandora start fix-login       # build/pull image, clone inside, open Claude in tmux
pandora port add fix-login 3000
pandora stop fix-login        # Claude saves its context, container stops
pandora resume fix-login      # same container, Claude picks up where it left off
pandora stop fix-login --prune
```

## Install

```
cargo install --path .
pandora doctor
```

You need these on the host:
- Docker
- the devcontainer CLI (`npm i -g @devcontainers/cli`)
- git and tmux
- an ssh-agent with your key loaded

`pandora init` also needs `gh` and `claude`.

## Configuration

`~/.config/pandora/config.toml`:

```toml
owner = "your-github-user"     # for `pandora clone <name>` and `pandora init`
registry = "ghcr.io/your-github-user"   # optional image cache
# git_host = "github.com"
```

You can also set `PANDORA_OWNER`, `PANDORA_REGISTRY` or `PANDORA_GIT_HOST` instead.
- If `owner` is unset, pandora uses the user that `gh` is logged in as.
- If `registry` is unset, images are kept locally only.

To push images, log in first: `echo $TOKEN | docker login ghcr.io -u <user> --password-stdin`. The token needs the `write:packages` scope.

## Commands

| Command | What it does |
|---|---|
| `init <name> [--public]` | Claude asks you about the project and writes a devcontainer config. pandora then creates the GitHub repo (private by default) and sparse-clones it into `./<name>`. |
| `clone <repo> [dir]` | Sparse clone that only checks out `.devcontainer/` / `.devcontainer.json`. `<repo>` can be `name`, `owner/name` or a URL. |
| `update` | `git pull --ff-only` inside a sparse clone. |
| `start <session> [--branch B] [--no-push] [--rebuild]` | Creates a new session from the current directory's config and opens Claude in a new tmux window. Fails if there is no devcontainer config or the session already exists. |
| `resume <session>` | Restarts a stopped session and opens `claude --continue`. If the session is still running, it just reopens the window. |
| `shell <session>` | Opens a login shell in the session, in a new tmux window. |
| `stop <session>` | Safe stop: see [How stop and resume work](#how-stop-and-resume-work). `--force` skips the context save, and `--prune` also purges. |
| `purge <session>` | Removes the container, workspace volume, network, port forwards and windows. Warns if there is unpushed work. |
| `list` | Lists sessions with their state, repo and forwarded ports. |
| `port add <session> HOST[:CONTAINER]` | Forwards `127.0.0.1:HOST` on the host to a port in the session. |
| `port ls [session]` / `port rm <session> HOST` | Lists or removes forwards. |
| `doctor` | Checks tools, ssh agent, credentials and registry login. |

## How a session is built

1. **Image.** The tag is a hash of everything under `.devcontainer/`. pandora uses the local image if there is one. Otherwise it pulls from the registry. If neither exists, it runs `devcontainer build` with the Claude Code feature added, then pushes the result.
2. **Container.** pandora runs `devcontainer up` with a generated override config. The override:
   - pins the image;
   - puts the workspace on a named volume instead of a host bind mount;
   - forwards the ssh-agent socket;
   - attaches the session network.
3. **Code.** The repo's `origin` is cloned inside the container over SSH, and the branch you are on is checked out (or created).
4. **Hooks.** `onCreateCommand`, `postCreateCommand` and the other hooks run after the clone, so they can see the code.
5. **Credentials.** pandora uses the first of these it finds:
   - a long-lived token from `claude setup-token`, read from `~/.config/pandora/claude-token` or `$CLAUDE_CODE_OAUTH_TOKEN`;
   - `$ANTHROPIC_API_KEY`;
   - the Claude login from your host's `~/.claude/.credentials.json`.

   The host login is the least reliable: it can expire inside the container, because the host and the container would keep rotating the same refresh token.
6. **Ports.** `forwardPorts` entries are forwarded automatically, each through a small socat container.

## How stop and resume work

`pandora stop` saves Claude's context before stopping:
1. It asks the interactive Claude to `/exit`.
2. It runs a headless `claude --continue -p`, which writes the current goal, status, decisions and next steps to Claude's memory and to `.pandora/HANDOFF.md`. That file is git-ignored through `.git/info/exclude`.
3. It stops the container. The container and its volume are kept, so transcripts, memory and uncommitted work all survive.

`pandora resume` starts the container again and opens `claude --continue`, which first reads the handoff.

## Isolation

The only host resources a session sees are:
- the ssh-agent socket;
- anything your project's own `devcontainer.json` mounts;
- ports you forward.

There is no egress firewall: a session can reach the internet.

## Limitations

- A Dockerfile build context outside `.devcontainer/` cannot be built from a sparse clone.
- Docker Compose based configs are not supported.

## Developing pandora

This repo has its own `.devcontainer` (Rust, Node, docker-in-docker, tmux and the devcontainer CLI), so you can work on pandora inside pandora: `pandora clone <owner>/pandora && cd pandora && pandora start dev`.
