# Audio worker third-party source notice

The dedicated Opus and convolution worker implementation introduced by
commit 5747cd725c71243b37a41eb30bfc87a91fcf6c96 is derived from the
[Vodka Continued project](https://git.gtahub.st/ClemEsBot1/vodka-continued),
distributed under GPL-3.0-or-later. The upstream snapshot used was
[3d2a9e53e063aa74593adc4d0a3a04b085d1829c](https://git.gtahub.st/ClemEsBot1/vodka-continued/src/commit/3d2a9e53e063aa74593adc4d0a3a04b085d1829c).

Source files copied intact at that snapshot (Git blob identifiers):

- [apu/workers.rs](https://git.gtahub.st/ClemEsBot1/vodka-continued/src/commit/3d2a9e53e063aa74593adc4d0a3a04b085d1829c/crates/larp-hle/src/modules/apu/workers.rs):
  509603073397c624a9a20ff9657576d13f6df21d
- [apu/workers/producer.rs](https://git.gtahub.st/ClemEsBot1/vodka-continued/src/commit/3d2a9e53e063aa74593adc4d0a3a04b085d1829c/crates/larp-hle/src/modules/apu/workers/producer.rs):
  fb3ef60291ae9ee068c868f70265b79b4c843d03

Credit to upstream contributors, including **skuzadev** for the original
worker and producer implementation
([0585b4086b34ce767e0e2e16274ddab240ceba9a](https://git.gtahub.st/ClemEsBot1/vodka-continued/commit/0585b4086b34ce767e0e2e16274ddab240ceba9a))
and **rodziggy** for the thread-refusal correction
([80d95ec5134636318d8deeaa91d4ccb6d19399fa](https://git.gtahub.st/ClemEsBot1/vodka-continued/commit/80d95ec5134636318d8deeaa91d4ccb6d19399fa)).
The upstream history records the additional contributors and scheduling
changes. LARP's associated integration adapts this worker implementation.

The original licensing terms remain in effect. The upstream
[README](https://git.gtahub.st/ClemEsBot1/vodka-continued/src/commit/3d2a9e53e063aa74593adc4d0a3a04b085d1829c/README.md)
declares GPL-3.0-or-later and the upstream
[LICENSE](https://git.gtahub.st/ClemEsBot1/vodka-continued/src/commit/3d2a9e53e063aa74593adc4d0a3a04b085d1829c/LICENSE)
provides the GPL version 3 text. This is compatible with LARP's
GPL-3.0-or-later declaration; see the repository [LICENSE](../LICENSE).
This notice supplements, rather than replaces, the original terms and
contributor notices.
