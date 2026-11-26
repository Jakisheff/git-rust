# PROGRESS: mgit, мини-git на Rust

Задача: полная перезапись проекта Jakisheff/git (учебный проект
по git-упражнениям) в виде собственной реализации git на Rust.
Реализация пишет и читает настоящий формат git (loose-объекты, index v2,
refs, reflog, pack-файлы в режиме чтения) и способна воспроизвести все
упражнения из documentation.md исходного проекта.

План: 8 часов, до ~03:05 (начало 26.11 19:05).
Факт: ~45 минут, завершено 26.11 19:50 (быстрее плана: ядро форматов
написано за один проход, ошибок компиляции оказалось мало).

## Критерии приёмки (все выполнены)

1. `cargo test` зелёный: 26 юнит-тестов + 2 интеграционных.
2. `exercises/replay.sh` воспроизводит разделы 1-11 documentation.md
   командами mgit в песочнице: REPLAY PASSED.
3. Реальный git читает результат: `git fsck --strict` без ошибок
   (hello, cloned_hello, голый hello.git), `git log --oneline --all`
   совпадает с выводом mgit, `git status --porcelain` совпадает
   с `mgit status --porcelain`.
4. mgit читает репозитории настоящего git, включая pack-файлы
   с дельта-цепочками (проверено на копии исходного hello
   и тестом reads_repository_created_by_real_git после `git gc`).

## Этапы

- [x] S1 Объектная база: init, hash-object, cat-file; объекты читает реальный git
- [x] S2 Индекс и коммиты: add, commit, log; fsck/log/status реального git
- [x] S3 Ссылки: branch, tag, checkout, reset, revert, mv, reflog
- [x] S4 Слияние и rebase: merge (ff, 3-way, конфликт), rebase
- [x] S5 Удалённые: clone, remote, fetch, push, pull, bare
- [x] S6 gc, полный replay, README, чистка

## Журнал

- 26.11 19:05. План 8 часов до ~03:05. Создан скелет crate (Cargo.toml,
  .gitignore, PROGRESS.md).
- 26.11 19:32. План уточнён: ~3 часа суммарно. Готовы S1-S3 целиком:
  ODB, index v2, refs, log, все команды. 26 юнит-тестов зелёные.
  Smoke-тест: репозиторий от mgit читается реальным git (fsck --strict
  чисто, log/status совпадают, hash-object идентичен).
- 26.11 19:50. Финиш. Полный сценарий разделов 1-11 прогнан и
  формализован (exercises/replay.sh, tests/exercises.rs): конфликт
  слияния, разрешение --ours, rebase с --continue, clone, bare, push,
  pull, gc. Добавлены rev:path, ^{tree}, DWIM checkout, tag -d,
  рекурсивный reflog expire (нашёл через fsck: старые записи указывали
  на объекты, удалённые gc). mgit log на исходном репозитории hello
  совпадает с git log. Поймана и исправлена плавающая ошибка тестов:
  коллизия имён временных папок двух параллельных тестов (одинаковые
  subsec_nanos); после исправления 30/30 прогонов стабильны. README
  написан, text_cleaner --check чисто. Факт: ~45 минут.

## Коммиты

- ca04dfc: S1-S3 (ядро и команды), 26 юнит-тестов.
- ff8aee5 и далее: S4-S6 (merge/rebase/remotes/gc), replay,
  интеграционные тесты, README.
