# Third-party notices

## Files copied from hushrun

These files were copied from hushrun (https://github.com/hushrun/hushrun) at commit
`827d2ba0897d02274ecc5004fbd7d00774c2e1d8`, and changed where their header says so. Each file
names the commit it came from. Add a line here for every file copied later.

| File here | hushrun file |
|---|---|
| `dist-workspace.toml` | `dist-workspace.toml` |
| `crates/adapters/src/redact.rs` | `crates/hushrun/src/cmd/wrap.rs` (secret redaction) |
| `crates/adapters/src/detect.rs` | `crates/hushrun/src/coding_agent.rs` (the idea only) |
| `crates/cli/src/cmd/hook/input.rs` | `crates/hushrun/src/cmd/hook_input.rs` |

hushrun's licence for them:

```
MIT License

Copyright (c) 2026 hushrun

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Fonts

`brand/fonts/` will hold Inter (© 2016 The Inter Project Authors) and IBM Plex Mono (© 2017 IBM
Corp.), unmodified, under the SIL Open Font License 1.1, with the licence text beside them.

## Rust crates

The crates the command and the app are built from, and their licences, are listed by
`cargo deny list` and checked against `deny.toml` in CI.
