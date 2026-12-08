# What

OneLoop is my personal coding assistant that is optimized for how I
solve engineering problems.

I recommend you build your own coding agent — [here is why I use
mine](https://www.birkey.co/2026-10-24-why-i-use-my-own-coding-agent.html).

**Curious?**  [Overview](https://www.birkey.co/OneLoop/) · [Mental
model](docs/mental-model.md)

**Want to try?**
```bash
curl --fail --silent --show-error --location \
  https://raw.githubusercontent.com/oneness/OneLoop/main/install.sh | bash
```

That installs `oneloop` and its `ol` alias into `~/.local/bin`, and
says so if that directory is not on `PATH`. Releases are built for Linux
x86_64 and macOS arm64; anywhere else, build from source. From a checkout,
`./ol` builds and runs the working tree, and `./ols` starts the pinned local
model server.

# Contributing

Sorry. No pull requests.

# License

MIT — see [LICENSE](LICENSE).
