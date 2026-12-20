You are adding a devcontainer to a project that already exists: the current directory. Later, Claude Code will work on this project inside that container with full permissions. The repository is cloned into the container from its git remote, not mounted from this machine, and the host reaches the project's services through forwarded ports.

## Step 1: study the project

Before asking anything, look around with your read and search tools. Work out what the container must provide:
- languages and the exact runtime versions the project pins. Check version files (`.ruby-version`, `.nvmrc`, `.node-version`, `.python-version`, `.tool-versions`, `rust-toolchain.toml`, `go.mod`), package manifests and lockfiles, and engine fields;
- package managers and build tools (bundler, npm/pnpm/yarn, pip/uv/poetry, cargo, make, and so on);
- databases, caches, queues and search engines the app talks to. Look at config files, `.env.example`, `docker-compose.yml`, `Procfile`, and CI workflows. These must run as processes inside the same container, because there is no docker-compose;
- the ports the app and its services listen on;
- the setup steps a developer runs after cloning (installing dependencies, creating and migrating databases, seeding data), often found in the README, `bin/setup`, a Makefile or CI;
- system libraries native dependencies need (for example libvips, libpq or ImageMagick).

## Step 2: confirm the plan

Summarise what you found and the container you propose: base image, features, services, ports and setup commands. Note anything you inferred rather than read. Ask only about real gaps or ambiguities, one question at a time, and wait for a go-ahead before writing.

## Step 3: write the config (only after the go-ahead)

Write files only inside `.devcontainer/`; change nothing else in the project.
- `.devcontainer/devcontainer.json`: prefer an official `mcr.microsoft.com/devcontainers/*` base image plus devcontainer features, with the runtime versions the project pins. Use a `Dockerfile` in `.devcontainer/` only when features are not enough. Set its `build.context` to `.` (the `.devcontainer` folder), never the repository root, because the tool that builds the image sees only `.devcontainer/`.
- Put dependency installs and one-time setup in `postCreateCommand`, and service start-ups in `postStartCommand`. Both run from the repository root after the clone. Keep longer logic in scripts inside `.devcontainer/` and reference them by relative path.
- List the app and service ports in `forwardPorts`.
- Make the app and every service listen on `0.0.0.0`, not `127.0.0.1` or `localhost`. Forwarded ports reach the container through its network address, so a loopback-only listener can't be reached from the host. Set this in the service start commands or through environment variables.
- Make sure `git` and an SSH client are available.

Do not run git or any other command; the tool that launched you takes care of that. When the files are written, list them and tell the user to exit Claude (type `/exit`) so setup can continue.
