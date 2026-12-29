<p align="center">
  <img alt="pandora: a pixel-art jewellery box with a red-eyed robot peeking out" width="192" src="assets/logo.svg">
</p>

<h1 align="center">pandora</h1>

<p align="center"><em>"But with her hands she raised the jar’s great lid, released all these, devising grievous cares for men."</em><br>— Hesiod, <em>Works and Days</em></p>

---

## What it is

`pandora` is a small command-line tool that runs [Claude Code](https://claude.com/claude-code) inside throwaway [devcontainers](https://containers.dev/).

Each **session** gets:
- its own container, built from the project's `.devcontainer` config;
- a fresh clone of the repository on a private Docker volume;
- its own Docker network;
- its own tmux window, running `claude --dangerously-skip-permissions`.

## Why

Letting an agent run without permission prompts is fast but risky on your own machine. pandora puts the agent in a box:

- **Isolation.** Claude can install packages, run services or wreck the filesystem, and none of it touches your host. The repo is cloned *inside* the container, so your local checkout is never mounted.
- **Parallel work.** Every session is an independent container and clone, so you can run several tasks side by side without them interfering.
- **Fast restarts.** Images are keyed by a hash of `.devcontainer/` and cached in a registry such as GHCR, so new sessions skip the build.
- **No meta-repos.** `pandora clone` checks out *only* a repo's `.devcontainer/`. You don't need a separate repository whose only job is to hold a devcontainer config.
- **Pause and resume.** `pandora stop` has Claude write down where it is before the container stops, and `pandora resume` picks the thread back up.

## Requirements

| Tool | Why |
|---|---|
| Docker | runs session containers |
| [devcontainer CLI](https://github.com/devcontainers/cli) (needs Node.js) | builds and starts containers from `devcontainer.json` |
| git | sparse clones |
| tmux | one window per session |
| ssh-agent with your key loaded | clones inside the container over SSH |
| `claude` | creates the auth token; used by `pandora init` |
| `gh` | `pandora init`, owner lookup, GHCR login |

pandora runs on Linux (including WSL2) and macOS. Linux gets prebuilt binaries; on macOS you build it from source, see [macOS](#macos).

## Setup

### Install or update

```sh
curl -fsSL https://raw.githubusercontent.com/jaimerson/pandora/main/install.sh | bash
```

This downloads the latest release for your OS and CPU, checks its SHA-256 checksum, and installs it to `~/.local/bin/pandora`. Run the same command again to update. Supported platforms: Linux and WSL (static musl builds), on x86_64 and arm64. On macOS the script stops and points you to [building from source](#macos).

Options are passed as environment variables to `bash`:

```sh
# a specific release, somewhere else
curl -fsSL https://raw.githubusercontent.com/jaimerson/pandora/main/install.sh \
  | PANDORA_VERSION=v0.1.7 PANDORA_INSTALL_DIR=/usr/local/bin bash
```

To build from source instead: `cargo install --path .`

### macOS

There are no prebuilt macOS binaries, so you build pandora yourself. It takes a minute or two.

1. **Compiler tools.** Install Apple's Command Line Tools, which provide the linker:

   ```sh
   xcode-select --install
   ```

2. **Rust 1.84 or newer**, through [rustup](https://rustup.rs):

   ```sh
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```

3. **pandora.** This builds the latest release into `~/.local/bin/pandora`. Run the same command again to update:

   ```sh
   tag=$(curl -fsSL https://api.github.com/repos/jaimerson/pandora/releases/latest \
     | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p')
   PANDORA_BUILD_VERSION="${tag#v}" cargo install --locked --force \
     --git https://github.com/jaimerson/pandora --tag "$tag" --root ~/.local
   ```

   `PANDORA_BUILD_VERSION` stamps the release number, so `pandora --version` matches the tag; cargo's own "Installed package" line shows the crate version, which is expected. Add `~/.local/bin` to your `PATH` if it isn't there already.

4. **Docker Desktop.** pandora reaches your SSH keys through the agent socket Docker Desktop shares with containers (`/run/host-services/ssh-auth.sock`). Other Docker runtimes for macOS haven't been tested. Load your key into the macOS agent so sessions can clone:

   ```sh
   ssh-add --apple-use-keychain ~/.ssh/id_ed25519
   ```

5. **The rest.** Run `pandora setup`. It installs tmux, `gh`, Node.js and the devcontainer CLI with Homebrew, asking before each command.

### Guided setup (recommended)

```sh
pandora setup
```

The setup walks through five steps:

1. **Tools**: checks each dependency and offers to install what is missing. It uses your package manager (apt, dnf, pacman or Homebrew), the official Docker and Claude Code install scripts, and `npm` for the devcontainer CLI, choosing a CLI version your Node.js supports. Each command is shown before it runs and needs your confirmation.
2. **SSH agent**: checks that an agent is running with keys loaded.
3. **Configuration**: asks for your GitHub owner and image registry, and writes `~/.config/pandora/config.toml`.
4. **Claude token**: runs `claude setup-token` if you need one, then asks you to paste the token. The input is hidden; only the last four characters are shown. The token is saved to `~/.config/pandora/claude-token` with mode `600`.
5. **GitHub token** (optional): asks for a token for `gh` inside sessions, hidden the same way, and saves it to `~/.config/pandora/gh-token`.

If you set a GHCR registry, setup also offers to log Docker in to it using your `gh` login. It finishes with `pandora doctor`.

### Manual setup

Everything `pandora setup` does can be done by hand.

**`~/.config/pandora/config.toml`**

```toml
# GitHub user or org used by `pandora clone <name>` and `pandora init`.
# If unset, pandora asks `gh` who you are.
owner = "your-github-user"

# Optional image cache. Images are pulled from here and pushed after a build.
# If unset, images stay local.
registry = "ghcr.io/your-github-user"

# Git host for shorthand repo names (default: github.com).
# git_host = "github.com"
```

The environment variables `PANDORA_OWNER`, `PANDORA_REGISTRY` and `PANDORA_GIT_HOST` override the file.

**`~/.config/pandora/claude-token`**: a long-lived token for Claude inside sessions.

```sh
claude setup-token          # follow the browser flow and copy the token
umask 077; mkdir -p ~/.config/pandora
cat > ~/.config/pandora/claude-token   # paste, press Enter, then Ctrl-D
```

pandora uses the first of these it finds:
1. `~/.config/pandora/claude-token`, or `$CLAUDE_CODE_OAUTH_TOKEN`;
2. `$ANTHROPIC_API_KEY`;
3. your host's `~/.claude/.credentials.json`.

The host login is a last resort and tends to expire inside containers.

**`~/.config/pandora/gh-token`**: the token `gh` uses inside sessions, exported as `GH_TOKEN`. If the file is missing, pandora reuses your host's `gh auth token`. That works with no setup, but it hands every session all of your login's scopes, and Claude runs there without permission prompts. A [fine-grained token](https://github.com/settings/personal-access-tokens/new) limited to the repos you work on is safer:

```sh
umask 077; mkdir -p ~/.config/pandora
cat > ~/.config/pandora/gh-token   # paste, press Enter, then Ctrl-D
```

**Registry login** (only if `registry` is set):

```sh
gh auth refresh -h github.com -s write:packages
gh auth token | docker login ghcr.io -u <your-user> --password-stdin
```

**SSH agent**: sessions clone over SSH through your forwarded agent:

```sh
eval "$(ssh-agent -s)" && ssh-add
```

Run `pandora doctor` at any time to check all of the above.

## Quick start

```sh
pandora clone acme/widget          # sparse clone: only the devcontainer config and a few project files
cd widget
cp .env.example .env               # optional: fill in local values; sessions get them as environment variables
pandora start fix-login            # build or pull the image, clone inside, open Claude in tmux
pandora port add fix-login 3000    # localhost:3000 → port 3000 in the session
pandora stop fix-login             # Claude saves its context, the container stops
pandora resume fix-login           # same container, Claude picks up where it left off
pandora stop fix-login --prune     # done: remove everything
```

To start a brand-new project, `pandora init my-app` has Claude interview you about the stack and write the devcontainer config. It then creates the GitHub repo and leaves a sparse clone in `./my-app`.

To containerize a project you already have, run `pandora init .` in its directory. Claude first studies the project: runtime version files, manifests and lockfiles, config, `.env.example`, CI workflows and setup scripts. It proposes a container and asks only about gaps; once you agree, it writes `.devcontainer/` and nothing else. In this mode Claude can read, search and write files but has no shell. pandora then checks the config, warns if anything outside `.devcontainer/` changed, and offers to commit it to your current branch and push. The push matters, because sessions clone the project from `origin` and run the setup scripts from that clone.

`resume` and `stop` without a session name act on the most recent session: the one most recently started or stopped. `stop` only considers running sessions and asks before it stops anything.

## Commands

| Command | What it does |
|---|---|
| `setup` | Interactive first-time setup. |
| `doctor` | Reports tools, agent, credentials and registry login. |
| `init <name> [--public]` | Claude-guided scaffolding of a new repo (private by default), followed by a sparse clone into `./<name>`. |
| `init .` | Claude studies the project in the current directory and adds a devcontainer to it, then offers to commit and push it. |
| `clone <repo> [dir]` | Sparse clone of `.devcontainer/` / `.devcontainer.json`, plus whichever of `.env.example`, `.gitignore`, the README, `.claude/` and `CLAUDE.md` the repo has. `.gitignore` keeps your `.env` and keys out of `git status`; the README and Claude files are for running Claude on the host in that directory. `<repo>` can be `name`, `owner/name` or a URL. |
| `update` | `git pull --ff-only` inside a sparse clone. It also adds paths newer pandora versions check out, such as `.env.example`, to clones made by older ones. Local edits to those files are kept. |
| `start <session> [--branch B] [--no-push] [--rebuild]` | Creates a new session from the current directory's config. Fails if there is no devcontainer config or the session already exists. |
| `resume [session]` | Restarts a stopped session and reopens Claude with `--continue`. If Claude is still running, it focuses its window; windows whose Claude has exited are closed and replaced. Without a name, it picks the most recent session. |
| `shell <session>` | Opens a login shell in the session, in a new tmux window. |
| `stop [session] [--force] [--prune]` | Safe stop with a context save. `--force` skips the save; `--prune` also purges. Without a name, it asks before stopping the most recent running session. |
| `purge <session>` | Removes the container, workspace volume, network, port forwards and windows. |
| `list` | Lists sessions with their state, repo and forwarded ports. |
| `port add <session> HOST[:CONTAINER]` | Forwards `127.0.0.1:HOST` on the host into the session. Unlike automatic forwards, it fails instead of moving if `HOST` is taken or held by another session. |
| `port ls [session]` / `port rm <session> HOST` | Lists or removes forwards. |
| `install-claude-skills [--force]` | Adds pandora's [Claude Code skills](#supervising-several-sessions-with-claude) to `.claude/skills/` in the current directory. Files you have edited are kept unless you pass `--force`. |
| `stats` | Shows disk usage per session (container and workspace), the image cache, pandora state, and Docker's build cache. |
| `cache prune [-y]` | Removes cached images that no session uses, after asking for confirmation. Registry copies stay. |
| `system prune [--force]` | **Deletes everything pandora created on this machine.** You must type `delete everything` to confirm. |

## Supervising several sessions with Claude

```sh
cd my-project
pandora install-claude-skills
```

This adds the `supervising-pandora-sessions` skill to `./.claude/skills/`. With it, a Claude Code session on the host, running inside tmux, can act as a supervisor: it groups GitHub issues, starts a pandora session for each group, relays questions between you and the agents, reviews their pull requests, and picks the work up again days later. Ask it, for example, to "act as a supervisor and implement issues 12, 15 and 18 with pandora sessions".

- Commit `.claude/skills/` to share the skill with the project, or run the command in your home directory to have it in every project.
- The skill belongs to the pandora version that installed it. After updating pandora, run the command again. It refuses to replace files that differ, whether you edited them or they come from another version; `--force` replaces them.
- The agents are told not to merge, deploy or comment on GitHub, but these are instructions, not enforcement: sessions run without permission prompts and with your GitHub token.

## Disk usage and cleanup

Each session costs:
- its container's writable layer;
- its workspace volume (the clone, dependencies and build output);
- an image. Images are shared between sessions of the same repo and config.

`pandora stats` shows all of this. Shared image layers are counted once in the total.

- **`pandora cache prune`** removes cached images that no session uses: old versions left behind when `.devcontainer/` changed, and images of repos you no longer work on. They come back from the registry, or are rebuilt, the next time they're needed. It reports the space actually freed. Layers still used by other images are not freed.
- **`pandora system prune`** is the reset button. It shows a large warning listing every session (including any unpushed work inside them), image and volume it will delete, then asks you to type `delete everything`. It removes:
  - all session containers, workspace volumes, networks and port forwards;
  - the cached images and the port-forward helper image;
  - pandora's state directory.

  It keeps your config and Claude token, anything in remote registries, your GitHub repos and your local sparse clones. `--force` skips the prompt and is meant for scripts.

## How a session works

0. **Config check.** The image is built from the devcontainer config in your directory, but the code is cloned fresh from `origin`. These must match, so pandora first fetches `origin` and compares your `.devcontainer` with the branch the session will clone: `--branch`, your current branch, or origin's default branch if that branch isn't on origin.
   - If a `pandora clone` checkout is simply behind and you haven't edited the config, pandora fast-forwards it, like `pandora update`, and says so.
   - Otherwise, for example with local edits, a full checkout or a different branch, pandora warns and continues. Your files are never overwritten.
   - If `origin` can't be reached, pandora warns that it couldn't check.
1. **Image.** The tag is a hash of everything under `.devcontainer/`. pandora tries the local image first, then pulls from the registry. If neither exists, it runs `devcontainer build` with the Claude Code feature added, then pushes the result.
2. **Container.** pandora runs `devcontainer up` with a generated override config. The override:
   - pins the image;
   - puts the workspace on a named volume instead of a host bind mount;
   - forwards the ssh-agent socket;
   - attaches the session network.
3. **Code.** The repo's `origin` is cloned inside the container, and your current branch is checked out (or created). Your git `user.name` and `user.email`, as resolved in the project directory, are set in the container so commits carry your identity. Nothing else from your git config is copied, since hooks and credential helpers usually point at host-only paths.
4. **Environment.** If the project directory on the host has a `.env` file, its variables are set in the session: in the Claude window, in `pandora shell` windows and in the lifecycle hooks. The supported syntax:
   - `KEY=value` lines, with an optional `export` prefix and `#` comments;
   - single quotes, which keep the value exactly as written;
   - double quotes, which may span lines and understand `\n`, `\t`, `\"`, `\\` and `\$`.

   `${VAR}` references are not expanded. Lines pandora can't read are skipped with a warning naming the line. `.env` is optional; without one, nothing is loaded.

   **Token precedence.** pandora sets three variables of its own: `CLAUDE_CODE_OAUTH_TOKEN` (or `ANTHROPIC_API_KEY`) and `GH_TOKEN`. In the Claude window, `pandora shell` windows and the stop's context save, pandora's values win over `.env` entries with the same names: the `.env` values load first and pandora's tokens are set after them. So Claude stays logged in and `gh` keeps your GitHub token even if your app's `.env` uses those names. Lifecycle hooks are different: they never receive pandora's tokens, so a hook sees whatever `.env` sets. To give your app a different GitHub token, use another variable name.

   The copy in the container (`~/.config/pandora/dotenv`) is readable only by the session's user, and it is not part of the image.
5. **Hooks.** `onCreateCommand`, `postCreateCommand` and the other hooks run after the clone, so they can see the code.
6. **Ports.** Each `forwardPorts` entry is forwarded automatically, through a small socat container on the session network. The host port matches the container port when it's free. If another session or program already holds it, pandora uses the next free port and tells you, so two sessions of the same app get `localhost:3000` and `localhost:3001`. Services must listen on `0.0.0.0` inside the container; a listener on `127.0.0.1` can't be reached through the forward.

**Stop and resume.**
- `pandora stop`:
  1. Asks the interactive Claude to `/exit`.
  2. Runs a headless `claude --continue -p`, which saves the goal, status, decisions and next steps to Claude's memory and to `.pandora/HANDOFF.md`. The file is git-ignored locally. This usually takes under a minute, and pandora prints a progress line every 15 seconds. The save doesn't read your keyboard. Ctrl-C cancels the whole stop and leaves the session running; run `pandora resume` to reopen Claude, or `stop --force` to stop without saving.
  3. Stops the container. Transcripts, memory and uncommitted work all survive.
  4. Removes the session's port forwards, so their host ports are free while the session is down. pandora records them first.
- `pandora resume` reads `.env` again, so edits take effect and a deleted `.env` clears the session's copy. It then restarts the container, recreates its port forwards (on the same host ports if they're still free, otherwise the next free ones), and opens `claude --continue`, which reads the handoff first. A Claude window that is still running keeps the variables it started with. A stopped session also follows your current ssh agent: what the container mounts is a link that `resume` re-points, so a new socket path after a new login or reboot doesn't matter. A session started without an agent has no mount, and `resume` can't add one.

## Isolation

The only host resources a session sees are:
- the ssh-agent socket;
- your Claude and GitHub tokens, and your git name and email;
- the variables in the project's `.env`;
- whatever your project's own `devcontainer.json` mounts;
- ports you forward explicitly.

There is no egress firewall: sessions can reach the internet.

## Limitations

- A Dockerfile build context outside `.devcontainer/` cannot be built from a sparse clone.
- A session keeps the image it was created with. If the project's `.devcontainer` changes later, for example to add a service, existing sessions don't get the change, and their hooks may fail because a tool is missing (resume warns and continues). To use the new config, start a new session.
- Docker Compose based devcontainer configs (`dockerComposeFile`) are not supported. This is deliberate: **a session's devcontainer should run its own services.** Install databases, caches and queues into the image and start them in `postStartCommand`:

  ```dockerfile
  # .devcontainer/Dockerfile
  FROM mcr.microsoft.com/devcontainers/base:bookworm
  RUN apt-get update && apt-get install -y --no-install-recommends postgresql redis-server
  ```

  ```jsonc
  // .devcontainer/devcontainer.json
  {
    "build": { "dockerfile": "Dockerfile" },
    "postStartCommand": "sudo service postgresql start && sudo service redis-server start",
    "forwardPorts": [5432, 6379]
  }
  ```

  Keeping everything in one container is what makes each session self-contained:
  - one image to cache;
  - one container to stop, resume or purge;
  - no services shared or clashing between parallel sessions.

  pandora's per-session container name, network and workspace volume are set through `runArgs` and `workspaceMount`. The devcontainer CLI ignores both for Compose configs, so pandora could not isolate a Compose session anyway. `pandora init` already sets up new projects this way.

## Developing pandora

This repo has its own `.devcontainer` (Rust, Node, docker-in-docker, tmux and the devcontainer CLI), so you can work on pandora inside pandora:

```sh
pandora clone <owner>/pandora && cd pandora && pandora start dev
```

The skills that `install-claude-skills` copies live in `src/skills/` and are compiled into the binary; a new file must also be listed in `src/skills.rs` (a test checks it).

Run the checks with `cargo test` and `cargo clippy --all-targets -- -D warnings`.

### Releases

`.github/workflows/ci.yml` runs on every pull request and every push to `main`:

1. **check**: `cargo fmt --check`, clippy with warnings as errors, the test suite, and a syntax check of `install.sh`.
2. **build**: static Linux binaries (musl) for x86_64 and arm64, packaged as `pandora-<target>.tar.gz` with a `.sha256` checksum. There are no macOS builds: GitHub's macOS runners were slow to start often enough to hold up releases, so macOS users build from source.
3. **release** (pushes to `main` only): publishes a GitHub release with generated notes, all archives and `install.sh` attached. The tag is `vMAJOR.MINOR.PATCH`:
   - `MAJOR.MINOR` comes from `Cargo.toml`.
   - `PATCH` is one more than the highest existing tag for that `MAJOR.MINOR`, or `0` if there is none.

   A merge only produces a release if something that ships changed since the last tag: `src/`, `build.rs`, `Cargo.toml`, `Cargo.lock`, `.cargo/` or `install.sh`. Docs, assets, the devcontainer and CI config changes still run the checks but don't publish a version. For a minor or major release, bump the version in `Cargo.toml` and commit it together with the updated `Cargo.lock` (run `cargo build` after the bump). For example, `1.0.0` makes the next merge `v1.0.0`, then `v1.0.1`, and so on.

The version is stamped into the binary at build time, so `pandora --version` shows the release tag.
