# PROGRESS: mgit — мини-git на Rust

Задача: полная перезапись проекта Jakisheff/git (учебный проект
по git-упражнениям) в виде собственной реализации git на Rust.
Реализация пишет и читает настоящий формат git (loose-объекты, index v2,
refs, reflog, pack-файлы read-only) и способна воспроизвести все
упражнения из documentation.md исходного проекта.

План: 8 часов, до ~03:05 (начало 26.11 19:05).

## Критерии приёмки

1. `cargo test` зелёный: модульные + интеграционные тесты.
2. `exercises/replay.sh` воспроизводит разделы 1-11 documentation.md
   командами mgit в песочнице.
3. Реальный git читает результат: `git fsck --strict` без ошибок,
   `git log --oneline --graph --all` совпадает с выводом mgit,
   `git status --porcelain` совпадает с `mgit status --porcelain`.
4. mgit читает репозитории настоящего git, включая pack-файлы
   (проверка на копии исходного репозитория hello).

## Этапы

- [ ] S1 Объектная база: init, hash-object, cat-file; объекты читает реальный git
- [ ] S2 Индекс и коммиты: add, commit, log; fsck/log/status реального git
- [ ] S3 Ссылки: branch, tag, checkout, reset, revert, mv, reflog
- [ ] S4 Слияние и rebase: merge (ff, 3-way, конфликт), rebase
- [ ] S5 Удалённые: clone, remote, fetch, push, pull, bare
- [ ] S6 gc, полный replay, README, чистка

## Журнал

- 26.11 19:05 — план 8 часов до ~03:05. Создан скелет crate (Cargo.toml,
  .gitignore, PROGRESS.md). Далее S1: объектная модель.
