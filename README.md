# ICStudio

## Build / Run / Install

Install JDK 25 and [`just`](https://github.com/casey/just). On Linux, also install `libegl1` and `libgl1` (Skia links against them). Then:

```bash
just bootstrap
just test-fast
just verify
```

Run the desktop workbench against a project:

```bash
just studio --project demo.icstudio
```

Without `just`, use the Maven Wrapper directly: `./mvnw -B -ntp verify` (on Windows, `.\mvnw.cmd -B -ntp verify`).

## License

MIT. See [LICENSE](LICENSE).
