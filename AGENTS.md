# Org Paper

## Commits

- Subject: Conventional Commits (`type(scope): summary`).
- Body: plain, human-readable sentences. State the change. State the reason.
- Last body line: `Assisted-by: <tool>`, for example `Assisted-by: OpenCode`.
- The user pushes. Agents do not push.

## Release

- Release subject: `release: vX.Y.Z`.
- In the release commit, add the version heading to `CHANGELOG.org`.
- After the release, add a new empty Unreleased section at the top. The compare link is its heading: `** [[compare:vX.Y.Z...HEAD][Unreleased]]`.

## Documentation and style

- Documentation is Org: `README.org`, `CHANGELOG.org`, `DEFERRED.org`, `docs/*.org`. Keep Org syntax correct.
- Write documentation and commit messages in English.
- Lead with the current fact. Add the previous behavior afterward only where readers need it.
- Keep evaluative decoration out. Facts only.
- One name per thing: Org Paper, Files, Sidebar.
- Split long parenthetical dashes into sentences.
