# Факты для оператора

## Порядок строк без `ORDER BY`

Публичного обещания порядка строк без `ORDER BY` нет. Наблюдаемая реализация обычного потокового скана `Latest` такова. Сырой бэкенд `Table::list_stream` идёт по байтовым ключам в порядке итератора диапазона бэкенда: Fjall обходит `keyspace.range(...)` и продолжает после `Bound::Excluded(last_key)` (`crates/storage/shamir-storage/src/stores/storage_fjall/store.rs:376-425`), хранилище в памяти — диапазон `TreeIndex` (`crates/storage/shamir-storage/src/stores/storage_in_memory.rs:236-260`). Для MVCC `TableManager::list_stream` использует поток `current_stream` (`crates/engine/shamir-engine-table/src/table_manager/accessors/table_manager_streaming.rs:143-175`); этот поток сначала выдаёт строки history, а после исчерпания history — строки, существующие только в overlay (фаза `DrainOverlay`: `crates/storage/shamir-tx/src/mvcc_store/history/mvcc_history.rs:717-810`; выдача остатков overlay — `drain_overlay`, `crates/storage/shamir-tx/src/mvcc_store/history/version_entry.rs:293-318`; порядок внутри overlay-остатков не заявляется). Сырой поток таблицы следует байтовому порядку ключей бэкенда, но комбинированный вывод MVCC (history + overlay) глобально по ключу не отсортирован.

Тест `test_limit_pushdown_no_order_by_matches_full_projection` (`crates/engine/shamir-engine/src/table/tests/index_lifecycle/base_index/index_scan_tests.rs:619`, fixture на строке 76) доказывает только то, что `LIMIT` сохраняет порядок полного результата; его fixture создаёт индекс `status_idx` и фильтрует по `status`, поэтому поведение скана без индекса он не доказывает. Если порядок строк важен, указывайте явный `ORDER BY`: порядок строк с одинаковыми значениями сортировки и стабильность такого порядка здесь не гарантируются.

## Базовая платформа Linux для архива

Архив для целевой платформы `x86_64-unknown-linux-gnu` собирается в задании на runner `ubuntu-latest` (`.github/workflows/release.yml:427–460`). Образы `rust:1.95-bookworm` и `debian:bookworm-slim` используются в отдельном задании сборки Docker-образа и проверки его запуска (`release.yml:544–568`), а не при сборке архива. Эти сведения не устанавливают минимальную glibc ABI или минимальную поддерживаемую версию Linux.

**not verified (не проверено):** минимальные версии glibc и ОС для исполняемого файла Linux из архива.

- **PROPOSED, owner decision pending — базовая платформа Linux:** объявлять минимальные версии glibc и ОС только после ABI-проверки и проверки запуска на выбранной базовой системе.
- **PROPOSED, owner decision pending — порядок строк:** не обещать стабильный порядок неявного сканирования; если он важен для приложения, требовать явный `ORDER BY`.
