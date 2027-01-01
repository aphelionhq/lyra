# Pull Request Template

## Description

Summary of the change and the issue it fixes, with any context or dependencies.
Fixes # (issue)

## Type of change

- [ ] Bug fix (non-breaking change which fixes an issue)
- [ ] New feature (non-breaking change which adds functionality)
- [ ] Breaking change (fix or feature that would cause existing functionality not to work as expected)
- [ ] This change requires a documentation update

## How has this been tested?

Commands run and what they showed (`cargo test`, `scripts/live-check.py`), and on which system.

## Checklist

- [ ] Branch is `LRA-<number>/<type>-<description>`, cut from `develop`
- [ ] PR title follows Conventional Commits (`feat: ...`, `fix: ...`)
- [ ] No AI co-author lines in commits (AI use may be disclosed here instead)
- [ ] The remote page can still call only `ytm_event` and `open_window`
- [ ] The companion API keeps the ytmdesktop v1 routes, fields and error codes
- [ ] I have performed a self-review of my code
- [ ] I have updated the documentation where needed
- [ ] New and existing tests pass locally
