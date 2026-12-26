# Current normal upgrade chances

These are the imported supplied1453 rules, not verified retail rates.
The normal-upgrade handler preserves the source roll algorithm.

The common generic weapon recipe using scroll379021000 has these chances:

| Upgrade | Database rate | Approximate effective chance | With supported +1000 booster |
| --- | ---: | ---: | ---: |
| +1 → +2 | 100% | 100% | 100% |
| +2 → +3 | 100% | 100% | 100% |
| +3 → +4 | 80% | 84.29% | 94.83% |
| +4 → +5 | 70% | 73.76% | 84.29% |
| +5 → +6 | 50% | 52.69% | 63.22% |
| +6 → +7 | 25% | 26.35% | 36.88% |
| +7 → +8 | 5% | 5.28% | 15.81% |
| +8 → +9 | 1% | 1.06% | 11.60% |
| +9 → +10 | 1% | 1.06% | 11.60% |

Other scrolls and item classes have different recipes. Generate a local report
with `python scripts/Export-UpgradeRates.py`. Its output
`docs/re/upgrade-rates.csv` is ignored by Git. A recipe appearing in the report
does not mean every special upgrade mode is implemented.

## Unique weapons and shields

A +0 unique takes no upgrade scroll. An Elemental Scroll (379020000) or its blessed
form (379025000) makes it +1, always and for 250,000 Noah; that step adds no
strength. The usual scrolls follow at the rates above, 250,000 Noah each. The
Scorpion Side (155550255) had no rows and class 0 in the source; migration 075 gives
it those of the other uniques (owner rule). The Centaur Bow and two copies of the
Gigantic Axe (130450259, 135750256) have none either; nothing drops them.

## Reverse conversion

The anvil accepts original Reverse Scroll379256000 with eligible normal items.
The actual1453 client sends this conversion as5B/7, not5B/2. Source shared/packets.h
defines ITEM_UPGRADE_REBIRTH=7 and UpgradeHandler::ItemUpgradeRebirth delegates
to ItemUpgrade with that subtype. The server accepts both bounded upgrade paths
and echoes7 for native reverse replies, including failures. Native dispatcher
0069CE3D/table0069D61C maps result subtypes2 and7 to the same004B01F0 parser.
The observed55-byte request contained Shard111210047 and379256000; the former
normal-only dispatch refused it before checking the correct recipe. Regression
now uses that native7 subtype for source poison and plain/Exceptional conversion.
Primary ITEM_UPGRADE conversion recipes retain their costs, result deltas and
10000 rates. Source UpgradeHandler permits ItemClass<=4 for bRateType4; requiring
exactly class4 incorrectly rejected normal high-class weapons/armor before they
could become reverse items. Required materials remain an exact multiset and
ownership, duplicate-slot, range, original-client result and persistence checks
still apply. Conversion does not accept a Trina/booster. Preview consumes nothing.

Source poison weapon recipes map +7/+8/+9/+10 to reverse +1/+5/+11/+21. The owner
also requests plain unenchanted +7 conversion. For original client weapons with
a compatible light reverse variant, the equivalent light recipe is derived from
the source poison recipe (origin suffix minus40, result delta plus10), retaining
the source cost/rate. This extension is an explicit local rule, not a recovered
retail recipe. Both source and derived results must exist as reverse class4
items in the imported metadata and original client; low-class weapons without a
reverse model are refused without consuming anything. No database rows are added.
Full reverse-upgrade recipes outside existing supported item kinds remain
separate from this conversion fix.

Evidence: primary `GameServer/UpgradeHandler.cpp::ItemUpgrade` uses
`myrand(0,myrand(9000,10000))`, succeeds when the roll is at most sGenRate,
and adds1000 for Trina, capped10000. The Rust normal-upgrade path matches this.
Thus sGenRate/100 is a table percentage, not precisely the effective probability.
The report averages min(rate+1,upper+1)/(upper+1) for all upper9000..10000;
it assumes uniform draws and does not model finite-PRNG correlations/modulo bias.
Preview always reports success and consumes no resources; it is not a rate test.

## Accessory compounding

The anvil's Upgrade Select window opens the native accessory compound window.
Its request is `5B 03`, 30 bytes: mode (1 real, 2 preview), anvil NPC, three
accessory entries and two material entries (item ID and bag slot). Replies use
subtype 3: preview `5B 03 02 01 <result id>`, real attempts `5B 03 01 <0|1>` with
five entries, refusals `5B 03 <mode> <2|3|4>` (cannot upgrade, coins, mismatch).
The window stays locked until a subtype 3 reply arrives. Evidence: native client
request builder `004B7AE0` and reply parser `004B7890`.

- Three identical earrings, pendants, rings or belts (item kind 91–94, unique
  extension 4/5) and one Accessory Compound Scroll 379159000 are required.
  No shop sells the scroll, and the one drop table with it (6602) belongs to no
  monster, so players can get it only from an operator.
  Enchant scrolls 379160000–379164000 are refused here; see below.
- The 1453 data has no accessory recipes. Item chains, costs (500,000 Noah for
  +0→+1, 240,000 after) and the scroll come from supplementary 2086 rows
  (migration 010; migration 035 fills them from the world template for saves that
  recorded 010 without data and have no recipes). A recipe's level is its position in the chain; +5 is the
  maximum, as later client extension rows only repeat +0 stats.
- A recipe applies when `nOriginItem` equals the accessory ID's last five
  digits and its result is the same accessory one level up (same extension
  name without "(+N)"); an exact `nOriginType` match is preferred among those.
  `nOriginType` uses 2086 extension numbers, which differ from the 1453 client
  (Kekuri Ring: 2086 type 20, 1453 extension 23), and the five digits repeat
  across tables, so type alone missed many rings and the name check keeps a
  recipe from turning one accessory into another. An audit of every
  compoundable 1453 accessory found 80 of 116 names chain to +5 (63 by type
  alone, now also Kekuri Ring, the class earrings, Lobo/Lupus/Lycaon pendants
  and others); the remaining 36 (Crimson set, Fire/Ice/Iron earrings, stat
  rings such as Strength) have no supplementary recipe and are refused.
- Success rates are an owner rule: +0→+1, +1→+2 and +2→+3 always succeed,
  +3→+4 succeeds 50% and +4→+5 25%. The 2086 rows contain only 0/100% and are not
  used for rates.
- Success replaces the first accessory with the result; the other two and one
  scroll are consumed. Failure destroys all three accessories and the scroll.
  Coins are charged either way. Preview consumes nothing.


## Accessory Enchant Scrolls

Known 1453 server behavior treats the STR/HP/DEX/INT/MP scrolls
(379160000–379164000) as ordinary class 0 upgrade rows (rate 10000, no Noah,
no index prefix check), not as the compound window: one accessory plus one
scroll through the normal anvil request (`5B 02`, 55 bytes). Each scroll lists
four grade suffixes (e.g. STR: 10020/10030/10040/10080) for two families
(10xxx and 50xxx); the result ID adds a per-suffix delta (e.g. +531 gives the
"+1" stat variant). The result is not an origin of any scroll, so it cannot be
enchanted twice. The rate is 100%, so the roll never burns the item; if a local
row ever lowers it, the normal burn-on-failure rule applies. Trina/boosters,
`5B 07` and stacked accessories are refused. Preview consumes nothing; success
swaps the accessory and consumes one scroll in one transaction. The rows are in
the existing `ITEM_UPGRADE` rule data (no migration). The native client has no
hard-coded scroll IDs, so whether its anvil window accepts an accessory in the
normal slot is unverified in-game.

## Remaining reverse branches

The 1453 table holds Reverse Scroll 379256000 rows (10000, 0 or 240000 Noah) and
Rebirth Upgrade Scroll 379257000 rows (2000). Known 1453 server behavior applies
the reverse scrolls to any item class up to 4, including class 0. An audit of
origin IDs against item metadata found class 0 origins with item extensions
3, 9, 10, 17 and 23 that have reverse rows and existing results, but the
matcher only accepts class 0 with extension 4 (Reverse Scroll) or 11/12
(rebirth). Those branches are still refused; widening needs an in-game check
that they are not plain non-upgradeable items.
