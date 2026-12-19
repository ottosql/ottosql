# Contributing to OttoSQL

Thank you for helping. Bug reports, ideas and pull requests are all welcome.

## Before you write code

For anything bigger than a small fix, open an [issue](https://github.com/ottosql/ottosql/issues)
first and say what you'd like to change. That way we can agree on the approach before you spend
time on it, and you won't build something that doesn't fit where OttoSQL is going.

## Your contribution is licensed under MIT

OttoSQL is released under the GNU General Public License, version 3 only (see [LICENSE](LICENSE)).
Contributions come in under the [MIT License](#the-mit-license-for-contributions) instead: by opening
a pull request, you license everything in it under MIT.

MIT lets your work go into every edition of OttoSQL, under GPL-3.0 or under any other licence,
without anyone having to come back and ask you. Your copyright stays yours.

Only send what you can license that way:

- your own work, or
- code under a licence that allows it (MIT, BSD, Apache-2.0 and the like), with a note in the pull
  request saying where it came from and under which licence.

Don't paste in code from GPL projects, from your employer's code without their permission, or from
anywhere else whose terms you aren't sure of.

## Sign off every commit

Every commit needs a `Signed-off-by:` line with your real name and the email address the commit is
made with. `git commit -s` adds it for you:

    Signed-off-by: Ada Lovelace <ada@example.com>

By signing off, you certify the [Developer Certificate of Origin](#developer-certificate-of-origin-11)
below, with MIT as the licence it refers to. A check on every pull request fails if a commit has no
sign-off. To add one to commits you've already made, then update the pull request:

    git rebase --signoff main
    git push --force-with-lease

## Making the change

- [Build from source](README.md#build-from-source) and run the tests with `cargo test`.
- Before you push, run `cargo fmt` and `cargo clippy --all-targets -- -D warnings`. CI runs both,
  then the tests on macOS, Windows and Linux, and a pull request is merged once they pass. CI uses
  the latest stable Rust: if its clippy finds something yours doesn't, run `rustup update`.
- Add or change tests for what you change. Most tests drive the app as a person would, through what
  a screen reader sees; `tests/` has plenty to copy from.
- A new dependency must be under a licence `scripts/notices/about.toml` accepts, as the release
  builds list every dependency's licence in the notices they ship and stop on any other.
  `task notices` checks.
- Keep a pull request to one change, and say in it what it does and why. For anything you can see,
  a screenshot helps.

## Security problems

Please don't report a security problem in a public issue. Report it privately instead, from the
repository's **Security** tab → **Report a vulnerability**.

## The MIT License, for contributions

Each contribution is licensed under these terms, "the Software" being the contribution.

```text
Copyright (c) the OttoSQL contributors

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

## Developer Certificate of Origin 1.1

```text
Developer Certificate of Origin
Version 1.1

Copyright (C) 2004, 2006 The Linux Foundation and its contributors.

Everyone is permitted to copy and distribute verbatim copies of this
license document, but changing it is not allowed.


Developer's Certificate of Origin 1.1

By making a contribution to this project, I certify that:

(a) The contribution was created in whole or in part by me and I
    have the right to submit it under the open source license
    indicated in the file; or

(b) The contribution is based upon previous work that, to the best
    of my knowledge, is covered under an appropriate open source
    license and I have the right under that license to submit that
    work with modifications, whether created in whole or in part
    by me, under the same open source license (unless I am
    permitted to submit under a different license), as indicated
    in the file; or

(c) The contribution was provided directly to me by some other
    person who certified (a), (b) or (c) and I have not modified
    it.

(d) I understand and agree that this project and the contribution
    are public and that a record of the contribution (including all
    personal information I submit with it, including my sign-off) is
    maintained indefinitely and may be redistributed consistent with
    this project or the open source license(s) involved.
```
