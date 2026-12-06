Payloads captured from kiro-cli 3.8.1 (2026-12-05) with probe hooks in a
scratch folder; only the folder was changed to `/home/u/proj`. Kiro fires
`SessionStart` for a new session only: a `--resume-id` start fires none, so
the first `UserPromptSubmit` is the first event a resumed session sends.
