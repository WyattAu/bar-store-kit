# Changelog

## 0.1.0

- Initial release: `Bar`/`Tick`/`Side`/`Interval`/`Provenance`/`Row`/
  `SeriesEnvelope`/`Record`/`SeriesSpec`, the estate.data v1 envelope
  (`kind = bar-store.<symbol>.<interval>`), append-only JSONL store with
  `read_series`/`read_bars`/`read_ticks`/`append`/`append_with`, strict
  row validation, strictly increasing timestamp enforcement, loud
  newer-version refusal, and legacy bare-tape aliases.
