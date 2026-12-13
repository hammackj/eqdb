CREATE TABLE bundles (
                id           TEXT PRIMARY KEY,
                contributor  TEXT NOT NULL,
                generator    TEXT NOT NULL,
                generated_at INTEGER NOT NULL,
                ingested_at  INTEGER NOT NULL,
                note         TEXT NOT NULL
            );
CREATE TABLE logs (
                contributor TEXT NOT NULL,
                id          TEXT NOT NULL,
                character   TEXT NOT NULL,
                server      TEXT NOT NULL,
                bytes       INTEGER NOT NULL,
                last_seen   INTEGER NOT NULL,
                PRIMARY KEY (contributor, id)
            );
CREATE TABLE rulesets (
                id          TEXT PRIMARY KEY,
                display     TEXT NOT NULL,
                note        TEXT NOT NULL,
                random_loot INTEGER NOT NULL DEFAULT 0
            );
CREATE TABLE recipe_tools (
                contributor TEXT NOT NULL,
                item_key    TEXT NOT NULL,
                PRIMARY KEY (contributor, item_key)
            );
CREATE TABLE servers (
                server      TEXT NOT NULL,
                display     TEXT NOT NULL,
                ruleset     TEXT NOT NULL,
                client_ruleset TEXT NOT NULL DEFAULT '',
                expansion   TEXT NOT NULL DEFAULT '',
                true_box    INTEGER NOT NULL DEFAULT 0,
                all_access  INTEGER NOT NULL DEFAULT 0,
                random_loot INTEGER NOT NULL DEFAULT 0,
                free_trade  INTEGER NOT NULL DEFAULT 0,
                observed    INTEGER NOT NULL DEFAULT 0,
                -- Not contributor-keyed: which ruleset Mischief plays by is a
                -- fact about the game, not somebody's observation, and two
                -- contributors disagreeing about it would be a bug rather
                -- than evidence.
                PRIMARY KEY (server)
            );
CREATE TABLE expansions (
                name        TEXT NOT NULL,
                sort_order  INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (name)
            );
CREATE TABLE expansion_zones (
                expansion   TEXT NOT NULL,
                zone        TEXT NOT NULL,
                -- Folded the same way every other zone name is, so a
                -- catalogue that says "Commonlands" can meet a log that says
                -- "West Commonlands" halfway.
                zone_key    TEXT NOT NULL,
                -- The expansion is part of the key because a zone can belong
                -- to more than one. Chardok and Veeshan's Peak shipped with
                -- Kunark and were revamped into later expansions, and both
                -- entries are true; keying on the zone alone silently kept
                -- whichever was written last.
                PRIMARY KEY (expansion, zone_key)
            );
CREATE TABLE drop_zones (
                contributor TEXT NOT NULL,
                item_key    TEXT NOT NULL,
                npc_key     TEXT NOT NULL,
                zone        TEXT NOT NULL,
                zone_key    TEXT NOT NULL,
                -- The zone label carries the difficulty: "The Ruins of Old
                -- Guk 2 (Adaptive)" is the same place as "The Ruins of Old
                -- Guk" at tier 2. Split so loot can be read one tier at a
                -- time instead of pooled across a place that plays
                -- differently at each.
                zone_base   TEXT NOT NULL DEFAULT '',
                difficulty  INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (contributor, item_key, npc_key, zone_key)
            );
CREATE TABLE kills (
                contributor TEXT NOT NULL,
                npc         TEXT NOT NULL,
                npc_key     TEXT NOT NULL,
                kills       INTEGER NOT NULL,
                PRIMARY KEY (contributor, npc_key)
            );
CREATE TABLE creatures (
                contributor    TEXT NOT NULL,
                name           TEXT NOT NULL,
                name_key       TEXT NOT NULL,
                zone           TEXT NOT NULL,
                zone_key       TEXT NOT NULL,
                mode           TEXT NOT NULL,
                difficulty     INTEGER NOT NULL,
                kills          INTEGER NOT NULL,
                deaths_to_it   INTEGER NOT NULL,
                health_samples INTEGER NOT NULL,
                health_min     INTEGER NOT NULL,
                health_median  INTEGER NOT NULL,
                health_max     INTEGER NOT NULL,
                max_hit        INTEGER NOT NULL,
                first_seen     INTEGER NOT NULL,
                last_seen      INTEGER NOT NULL,
                PRIMARY KEY (contributor, zone_key, mode, difficulty, name_key)
            );
CREATE TABLE creature_melee (
                contributor TEXT NOT NULL,
                name_key    TEXT NOT NULL,
                zone_key    TEXT NOT NULL,
                mode        TEXT NOT NULL,
                difficulty  INTEGER NOT NULL,
                character   TEXT NOT NULL,
                level       INTEGER NOT NULL,
                stance      TEXT NOT NULL,
                swings      INTEGER NOT NULL,
                hits        INTEGER NOT NULL,
                misses      INTEGER NOT NULL,
                avoided     INTEGER NOT NULL,
                damage      INTEGER NOT NULL,
                max_hit     INTEGER NOT NULL,
                PRIMARY KEY (contributor, zone_key, mode, difficulty, name_key, character, level, stance)
            );
CREATE TABLE quests (
                contributor TEXT NOT NULL,
                name        TEXT NOT NULL,
                name_key    TEXT NOT NULL,
                giver       TEXT NOT NULL,
                zone        TEXT NOT NULL,
                zone_key    TEXT NOT NULL,
                classes     TEXT NOT NULL,
                start       TEXT NOT NULL,
                steps       TEXT NOT NULL,
                items       TEXT NOT NULL,
                reward      TEXT NOT NULL,
                notes       TEXT NOT NULL,
                dialogue    TEXT NOT NULL,
                source      TEXT NOT NULL,
                -- Whether the game tracks this as a task. A quest and a task
                -- are the same thing; older quests simply predate the system
                -- and are driven by talking to somebody instead.
                task        INTEGER NOT NULL DEFAULT 0,
                weekly      INTEGER NOT NULL DEFAULT 0,
                updated     INTEGER NOT NULL, achievement TEXT NOT NULL DEFAULT '', expansion TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (contributor, name_key)
            );
CREATE TABLE quest_items (
                contributor TEXT NOT NULL,
                name_key    TEXT NOT NULL,
                item        TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                PRIMARY KEY (contributor, name_key, base_key)
            );
CREATE TABLE published (
                kind    TEXT NOT NULL,
                key     TEXT NOT NULL,
                marked  INTEGER NOT NULL,
                PRIMARY KEY (kind, key)
            );
CREATE TABLE aa (
                contributor  TEXT NOT NULL,
                name         TEXT NOT NULL,
                name_key     TEXT NOT NULL,
                category     TEXT NOT NULL,
                class        TEXT NOT NULL,
                -- '|'-joined. The wiki tables an ability once per class that
                -- can buy it, but Quick Evacuation bought by a druid is the
                -- same ability a wizard buys; the classes are merged onto one
                -- row rather than one of them being dropped on the floor.
                ranks        INTEGER NOT NULL,
                -- JSON array of costs, nulls preserved: an unestablished rank
                -- price is not a free one, and flattening it to 0 would erase
                -- exactly the gaps observations can fill.
                costs        TEXT NOT NULL,
                description  TEXT NOT NULL,
                requirements TEXT NOT NULL,
                -- The game's own id, where a client dump supplied one. The
                -- wiki knows abilities only by name.
                ability_id   INTEGER,
                -- JSON array: what each rank does, in the client's words. The
                -- wiki has one sentence for the whole ability, and the
                -- difference between rank 1 and rank 4 is the point.
                rank_descriptions TEXT NOT NULL DEFAULT '[]', expansion TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (contributor, name_key)
            );
CREATE TABLE aa_observed (
                contributor  TEXT NOT NULL,
                ability      TEXT NOT NULL,
                name_key     TEXT NOT NULL,
                rank         INTEGER NOT NULL,
                invested     INTEGER NOT NULL,
                observations INTEGER NOT NULL,
                PRIMARY KEY (contributor, name_key, rank, invested)
            );
CREATE TABLE faction_hits (
                contributor  TEXT NOT NULL,
                creature     TEXT NOT NULL,
                creature_key TEXT NOT NULL,
                -- Part of the key. The same name in two zones is usually two
                -- creatures with different faction tables, and merging them
                -- reports a creature that moves every faction either does.
                zone         TEXT NOT NULL DEFAULT '',
                zone_key     TEXT NOT NULL DEFAULT '',
                faction      TEXT NOT NULL,
                faction_key  TEXT NOT NULL,
                -- JSON array of {amount, times}: a hit that varies keeps both
                -- values rather than being averaged into one nobody got.
                adjustments  TEXT NOT NULL,
                kills        INTEGER NOT NULL,
                PRIMARY KEY (contributor, creature_key, zone_key, faction_key)
            );
CREATE TABLE turnins (
                contributor TEXT NOT NULL,
                npc         TEXT NOT NULL,
                npc_key     TEXT NOT NULL,
                item        TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                faction     TEXT NOT NULL,
                faction_key TEXT NOT NULL,
                adjustments TEXT NOT NULL,
                -- How many items crossed, and in how many gestures. Kept
                -- apart because one offer of four hundred is not four hundred
                -- offers, and only the second is a count of anything.
                offered     INTEGER NOT NULL,
                handins     INTEGER NOT NULL,
                PRIMARY KEY (contributor, npc_key, base_key, faction_key)
            );
CREATE TABLE spells (
                id          INTEGER NOT NULL,
                name        TEXT NOT NULL,
                name_key    TEXT NOT NULL,
                -- Punctuation stripped. A fallback for matching an item name
                -- against a spell name when the two were transcribed by
                -- different hands, and only ever used where it is unique:
                -- it merges Frost Bolt with Frostbolt.
                loose_key   TEXT NOT NULL DEFAULT '',
                mana        INTEGER NOT NULL,
                range_      INTEGER NOT NULL,
                aoe_range   INTEGER NOT NULL,
                cast_ms     INTEGER NOT NULL,
                recovery_ms INTEGER NOT NULL,
                recast_ms   INTEGER NOT NULL,
                duration_formula INTEGER NOT NULL,
                duration_ticks   INTEGER NOT NULL,
                resist      INTEGER NOT NULL,
                target      INTEGER NOT NULL,
                skill       INTEGER NOT NULL,
                icon        INTEGER NOT NULL,
                gem_icon    INTEGER NOT NULL,
                description TEXT NOT NULL,
                -- JSON, because they are read back whole and never queried
                -- across: effect slots, reagents and the client's messages.
                effects     TEXT NOT NULL,
                reagents    TEXT NOT NULL,
                messages    TEXT NOT NULL,
                -- The lowest level any class can cast it at, and how many
                -- classes can. Denormalised so the list can sort and filter
                -- without opening every spell's class table.
                min_level   INTEGER NOT NULL,
                class_count INTEGER NOT NULL, upgrade_of INTEGER NOT NULL DEFAULT 0, recourse INTEGER NOT NULL DEFAULT 0, hate INTEGER NOT NULL DEFAULT 0, hit_number INTEGER NOT NULL DEFAULT 0, max_targets INTEGER NOT NULL DEFAULT 0, endurance INTEGER NOT NULL DEFAULT 0, discipline INTEGER NOT NULL DEFAULT 0, bonus_hate INTEGER NOT NULL DEFAULT 0, aoe_duration INTEGER NOT NULL DEFAULT 0, line TEXT NOT NULL DEFAULT '', expansion TEXT NOT NULL DEFAULT '', expansion_order INTEGER NOT NULL DEFAULT 0, category TEXT NOT NULL DEFAULT '', subcategory TEXT NOT NULL DEFAULT '', teleport_zone TEXT NOT NULL DEFAULT '', timer_id INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (id)
            );
CREATE TABLE spell_classes (
                id       INTEGER NOT NULL,
                class    TEXT NOT NULL,
                level    INTEGER NOT NULL,
                PRIMARY KEY (id, class)
            );
CREATE TABLE markers (
                contributor  TEXT NOT NULL,
                name         TEXT NOT NULL,
                name_key     TEXT NOT NULL,
                -- The zone ARCHIVE, not the display name: two difficulty
                -- variants of a zone share one map, so the display name does
                -- not identify the picture a marker belongs on.
                zone_short   TEXT NOT NULL,
                x            REAL NOT NULL,
                y            REAL NOT NULL,
                z            REAL NOT NULL,
                kind         TEXT NOT NULL,
                -- Position is part of the key. A zone holds several spawns
                -- sharing a name -- Befallen has five `a shadowknight`
                -- hundreds of units apart -- and keying on the name alone
                -- would keep one of them and silently drop the rest.
                PRIMARY KEY (contributor, zone_short, name_key, x, y)
            );
CREATE TABLE zone_shortnames (
                contributor  TEXT NOT NULL,
                zone         TEXT NOT NULL,
                zone_key     TEXT NOT NULL,
                zone_short   TEXT NOT NULL,
                PRIMARY KEY (contributor, zone_key)
            );
CREATE TABLE considers (
                contributor  TEXT NOT NULL,
                creature     TEXT NOT NULL,
                creature_key TEXT NOT NULL,
                -- JSON array of {level, times}: a name can cover spawns at
                -- several levels and they are kept apart, not averaged.
                levels       TEXT NOT NULL,
                rare         INTEGER NOT NULL,
                considers    INTEGER NOT NULL,
                PRIMARY KEY (contributor, creature_key)
            );
CREATE TABLE achievements (
                contributor TEXT NOT NULL,
                name        TEXT NOT NULL,
                name_key    TEXT NOT NULL,
                -- Both empty for an achievement known only from the log line
                -- that announced it. A dump of the achievement window fills
                -- them in, and it lists the ones nobody has earned too.
                category    TEXT NOT NULL DEFAULT '',
                requirements TEXT NOT NULL DEFAULT '[]',
                PRIMARY KEY (contributor, name_key)
            );
CREATE TABLE observed_recipes (
                contributor TEXT NOT NULL,
                product     TEXT NOT NULL,
                product_key TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                skill       TEXT NOT NULL,
                skill_key   TEXT NOT NULL,
                basis       TEXT NOT NULL,
                combines    INTEGER NOT NULL,
                costed      INTEGER NOT NULL,
                successes   INTEGER NOT NULL,
                failures    INTEGER NOT NULL,
                unpriced    TEXT NOT NULL,
                PRIMARY KEY (contributor, product_key, skill_key)
            );
CREATE TABLE observed_components (
                contributor TEXT NOT NULL,
                product_key TEXT NOT NULL,
                skill_key   TEXT NOT NULL,
                item        TEXT NOT NULL,
                item_key    TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                per_combine REAL NOT NULL,
                PRIMARY KEY (contributor, product_key, skill_key, item_key)
            );
CREATE TABLE patches (
                -- The snapshot this patch was read from, e.g.
                -- 2026-08-18-post-patch. Unique, and what patch_spells joins.
                label         TEXT NOT NULL,
                -- The label's date, lifted out at import so everything
                -- downstream sorts and reads by it without parsing again.
                date          TEXT NOT NULL,
                -- The snapshot it was compared against, so a reader can check
                -- the claim rather than take it on trust.
                previous      TEXT NOT NULL DEFAULT '',
                files_changed INTEGER NOT NULL DEFAULT 0,
                files_added   INTEGER NOT NULL DEFAULT 0,
                files_removed INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (label)
            );
CREATE TABLE patch_spells (
                label    TEXT NOT NULL,
                spell_id INTEGER NOT NULL,
                -- Carried rather than joined. A spell the patch removed has
                -- no row in `spells` any more, and the name it went out under
                -- is the only thing left to call it.
                name     TEXT NOT NULL DEFAULT '',
                -- added, removed, or changed.
                kind     TEXT NOT NULL,
                -- Which field moved, for a change; empty otherwise.
                field    TEXT NOT NULL DEFAULT '',
                -- Position within that field's changes, assigned at ingest.
                -- In the key because one field routinely moves in several
                -- ways at once: `effects` is a list of slots, and a rebalance
                -- says "slot 1: base 7454 -> 3314" and eleven more like it.
                -- Keyed on the field alone those twelve are one row and the
                -- last written wins — 297 of one patch's 380 changes vanished
                -- without a word, which is the same bug `achievement_steps`
                -- carries a `seq` to avoid.
                seq      INTEGER NOT NULL DEFAULT 0,
                -- The change already rendered into a sentence — "Shadowknight
                -- 8 -> 5". Done at import while both sides are still in hand;
                -- see tools/import-patches.py.
                said     TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (label, spell_id, kind, field, seq)
            );
CREATE TABLE item_catalogue (
                 id          INTEGER NOT NULL,
                 name        TEXT NOT NULL,
                 name_key    TEXT NOT NULL,
                 base_key    TEXT NOT NULL,
                 lore        TEXT NOT NULL,
                 icon        INTEGER NOT NULL,
                 itemtype    INTEGER NOT NULL,
                 slots       INTEGER NOT NULL,
                 size        INTEGER NOT NULL,
                 -- Tenths of a stone, as the file writes it. The client
                 -- shows 7.2 for 72 and so does the page.
                 weight      INTEGER NOT NULL,
                 req_level   INTEGER NOT NULL,
                 rec_level   INTEGER NOT NULL,
                 classes     INTEGER NOT NULL,
                 races       INTEGER NOT NULL,
                 stack_size  INTEGER NOT NULL,
                 -- Two separate facts, not one stronger one. no_drop is the
                 -- standard-server rule; no_drop_fv says it holds on Firiona
                 -- Vie too, where the ruleset otherwise frees no-drop items.
                 no_drop     INTEGER NOT NULL,
                 no_drop_fv  INTEGER NOT NULL,
                 no_rent     INTEGER NOT NULL,
                 magic       INTEGER NOT NULL,
                 attunable   INTEGER NOT NULL,
                 prestige    INTEGER NOT NULL,
                 heirloom    INTEGER NOT NULL,
                 tradeskills INTEGER NOT NULL,
                 stats       TEXT NOT NULL,
                 effects     TEXT NOT NULL,
                 augslots    TEXT NOT NULL,
                 -- The collection's own attribution, carried rather than
                 -- stripped: a number is worth more when it can say who
                 -- established it and when.
                 submitter   TEXT NOT NULL,
                 verified    TEXT NOT NULL,
                 verified_by TEXT NOT NULL,
                 collected   TEXT NOT NULL,
                 source      TEXT NOT NULL,
                 PRIMARY KEY (id)
             );
CREATE TABLE item_catalogue_effects (
                 spell_id INTEGER NOT NULL,
                 base_key TEXT NOT NULL,
                 name     TEXT NOT NULL,
                 -- worn, click, proc, focus, scroll, bard.
                 kind     TEXT NOT NULL
             );
CREATE TABLE factions (
                 id       INTEGER NOT NULL,
                 name     TEXT NOT NULL,
                 name_key TEXT NOT NULL,
                 -- Where standing can go. Shown beside a value, because
                 -- 1,100 means little without the 2,000 it is out of.
                 floor    INTEGER NOT NULL,
                 ceiling  INTEGER NOT NULL,
                 category TEXT NOT NULL,
                 PRIMARY KEY (id)
             );
CREATE TABLE achievement_catalogue (
                 id          INTEGER NOT NULL,
                 name        TEXT NOT NULL,
                 name_key    TEXT NOT NULL,
                 description TEXT NOT NULL,
                 points      INTEGER NOT NULL,
                 category    TEXT NOT NULL,
                 -- JSON: the category and everything above it, so a page can
                 -- show where something sits without climbing the tree.
                 path        TEXT NOT NULL,
                 PRIMARY KEY (id)
             );
CREATE TABLE achievement_steps (
                 achievement INTEGER NOT NULL,
                 -- Position within the achievement, assigned here. The
                 -- client's own index is not unique: Epic 1.0 numbers both
                 -- "Obtain Earthcaller" and "Obtain Swiftwind" as 1, being
                 -- different classes' epics under one achievement. Keying on
                 -- it dropped 225 real requirements without a word.
                 seq         INTEGER NOT NULL,
                 idx         INTEGER NOT NULL,
                 kind        TEXT NOT NULL,
                 value       INTEGER NOT NULL,
                 text        TEXT NOT NULL,
                 PRIMARY KEY (achievement, seq)
             );
CREATE TABLE item_index (
                base_key  TEXT PRIMARY KEY,
                name      TEXT NOT NULL,
                looted    INTEGER NOT NULL DEFAULT 0,
                creatures INTEGER NOT NULL DEFAULT 0,
                vendors   INTEGER NOT NULL DEFAULT 0,
                recipes   INTEGER NOT NULL DEFAULT 0,
                stats     INTEGER NOT NULL DEFAULT 0,
                icon      INTEGER NOT NULL DEFAULT 0
            );
CREATE TABLE drops (
                contributor TEXT NOT NULL,
                -- Both, deliberately. The RULESET is what pages group by,
                -- and it is the right unit: servers sharing rules see the same
                -- table, including the random-loot TLPs, which shuffle once
                -- per ruleset rather than once per server. Splitting them
                -- would halve the evidence behind every drop for nothing.
                -- The SERVER is kept for provenance -- a surprising drop can
                -- be traced back to the log that produced it, and a server
                -- filed under the wrong ruleset can be found and moved
                -- without re-collecting anything.
                server      TEXT NOT NULL DEFAULT '',
                ruleset     TEXT NOT NULL DEFAULT 'standard',
                item        TEXT NOT NULL,
                item_key    TEXT NOT NULL,
                npc         TEXT NOT NULL,
                npc_key     TEXT NOT NULL,
                zones       TEXT NOT NULL,
                looted      INTEGER NOT NULL,
                quantity    INTEGER NOT NULL,
                first_seen  INTEGER NOT NULL,
                last_seen   INTEGER NOT NULL, base_key TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (contributor, server, item_key, npc_key)
            );
CREATE TABLE vendors (
                contributor TEXT NOT NULL,
                item        TEXT NOT NULL,
                item_key    TEXT NOT NULL,
                merchant    TEXT NOT NULL,
                merchant_key TEXT NOT NULL,
                zone        TEXT NOT NULL,
                unit_copper INTEGER NOT NULL,
                bought      INTEGER NOT NULL,
                -- Times the merchant stated the price without a sale. The
                -- same number a purchase establishes, gathered by clicking
                -- the item in their window instead of buying it.
                quoted      INTEGER NOT NULL DEFAULT 0,
                last_bought INTEGER NOT NULL, base_key TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (contributor, item_key, merchant_key)
            );
CREATE TABLE recipes (
                contributor TEXT NOT NULL,
                id          TEXT NOT NULL,
                product     TEXT NOT NULL,
                product_key TEXT NOT NULL,
                skill       TEXT NOT NULL,
                skill_key   TEXT NOT NULL,
                yields      INTEGER,
                trivial     INTEGER,
                containers  TEXT NOT NULL,
                notes       TEXT NOT NULL,
                -- Whether the inputs are recorded at all. An absent list is
                -- not an empty one, and the page has to be able to say so.
                has_components INTEGER NOT NULL, product_base_key TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (contributor, id)
            );
CREATE TABLE recipe_components (
                contributor TEXT NOT NULL,
                recipe_id   TEXT NOT NULL,
                item        TEXT NOT NULL,
                item_key    TEXT NOT NULL,
                qty         INTEGER NOT NULL,
                vendor      INTEGER NOT NULL, base_key TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (contributor, recipe_id, item_key)
            );
CREATE TABLE item_facts (
                contributor  TEXT NOT NULL,
                item         TEXT NOT NULL,
                base_key     TEXT NOT NULL,
                source       TEXT NOT NULL,
                evidence     TEXT NOT NULL,
                flags        TEXT NOT NULL,
                classes      TEXT NOT NULL,
                races        TEXT NOT NULL,
                slot         TEXT NOT NULL,
                size         TEXT NOT NULL,
                weight       REAL,
                skill        TEXT NOT NULL,
                base_dmg     INTEGER,
                delay        INTEGER,
                dmg_bon      INTEGER,
                ratio        REAL,
                effects      TEXT NOT NULL,
                note         TEXT NOT NULL,
                lore         TEXT NOT NULL DEFAULT '',
                value_copper INTEGER,
                -- Whether the client's "Unmodified" box was ticked. NULL for
                -- a reading taken before anybody recorded it, which is not
                -- the same as false.
                unmodified   INTEGER, server TEXT NOT NULL DEFAULT '', ruleset TEXT NOT NULL DEFAULT 'standard',
                PRIMARY KEY (contributor, base_key)
            );
CREATE TABLE item_augments (
                contributor TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                slot        TEXT NOT NULL,
                item        TEXT NOT NULL,
                -- The base item an exaltation is made from: "Golem Metal Wand
                -- (Exaltation)" links to Golem Metal Wand, because that is
                -- where the effect actually comes from.
                source_key  TEXT NOT NULL,
                PRIMARY KEY (contributor, base_key, slot)
            );
CREATE TABLE item_facts_stats (
                contributor TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                name        TEXT NOT NULL,
                value       INTEGER NOT NULL,
                -- Nullable: a reading from a game without heroic stats has
                -- no answer here, which is not the same as +0.
                heroic      INTEGER,
                PRIMARY KEY (contributor, base_key, name)
            );
CREATE TABLE item_effects (
                contributor TEXT NOT NULL,
                item        TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                -- proc, click, charge, worn or focus.
                kind        TEXT NOT NULL,
                spell       TEXT NOT NULL,
                spell_key   TEXT NOT NULL,
                -- What the tooltip said after the name: a level requirement,
                -- a cast time, a cooldown. Verbatim.
                detail      TEXT NOT NULL,
                PRIMARY KEY (contributor, base_key, kind, spell_key)
            );
CREATE TABLE item_ids (
                contributor  TEXT NOT NULL,
                item         TEXT NOT NULL,
                base_key     TEXT NOT NULL,
                item_id      INTEGER NOT NULL,
                -- Keyed on the id as well as the name: two items can share a
                -- display name, and collapsing them would invent one item
                -- where the game has two.
                PRIMARY KEY (contributor, base_key, item_id)
            );
CREATE TABLE 'spells_fts_data'(id INTEGER PRIMARY KEY, block BLOB);
CREATE TABLE 'spells_fts_idx'(segid, term, pgno, PRIMARY KEY(segid, term)) WITHOUT ROWID;
CREATE TABLE 'spells_fts_docsize'(id INTEGER PRIMARY KEY, sz BLOB);
CREATE TABLE 'spells_fts_config'(k PRIMARY KEY, v) WITHOUT ROWID;
CREATE TABLE faction_modifiers (
                 faction  INTEGER NOT NULL,
                 who      INTEGER NOT NULL,
                 who_name TEXT NOT NULL,
                 kind     TEXT NOT NULL,
                 adjust   INTEGER NOT NULL,
                 PRIMARY KEY (faction, who)
             );
CREATE TABLE recipe_expansions (
                product_key TEXT NOT NULL,
                skill_key   TEXT NOT NULL,
                expansion   TEXT NOT NULL,
                PRIMARY KEY (product_key, skill_key)
            );
CREATE TABLE quest_locations (
                quest_key TEXT NOT NULL,
                quest     TEXT NOT NULL,
                step      INTEGER NOT NULL,
                text      TEXT NOT NULL,
                zone      TEXT NOT NULL,
                zone_key  TEXT NOT NULL,
                x         REAL NOT NULL,
                y         REAL NOT NULL,
                z         REAL NOT NULL,
                src       TEXT NOT NULL,
                seen      INTEGER NOT NULL
            );
CREATE TABLE quest_kills (
                quest_key TEXT NOT NULL,
                quest     TEXT NOT NULL,
                step      INTEGER NOT NULL,
                target    TEXT NOT NULL,
                npc       TEXT NOT NULL,
                npc_key   TEXT NOT NULL,
                zone      TEXT NOT NULL,
                x         REAL NOT NULL,
                y         REAL NOT NULL,
                z         REAL NOT NULL,
                seen      INTEGER NOT NULL
            );
CREATE TABLE npc_spots (
                npc        TEXT NOT NULL,
                npc_key    TEXT NOT NULL,
                zone_short TEXT NOT NULL,
                x          REAL NOT NULL,
                y          REAL NOT NULL,
                z          REAL NOT NULL,
                how        TEXT NOT NULL,
                seen       INTEGER NOT NULL
            );
CREATE TABLE quest_npcs (
                quest_key TEXT NOT NULL,
                quest     TEXT NOT NULL,
                step      INTEGER NOT NULL,
                npc       TEXT NOT NULL,
                npc_key   TEXT NOT NULL
            );
CREATE TABLE aa_abilities (
                id        INTEGER PRIMARY KEY,
                name      TEXT NOT NULL,
                name_key  TEXT NOT NULL,
                classes   INTEGER NOT NULL,
                max_rank  INTEGER NOT NULL,
                type      INTEGER NOT NULL,
                timer     INTEGER NOT NULL,
                ord       INTEGER NOT NULL,
                activated INTEGER NOT NULL
            );
CREATE TABLE aa_ranks (
                aa          INTEGER NOT NULL,
                rank        INTEGER NOT NULL,
                rank_id     INTEGER NOT NULL,
                level       INTEGER NOT NULL,
                cost        INTEGER NOT NULL,
                total_cost  INTEGER NOT NULL,
                recast      INTEGER NOT NULL,
                spell       INTEGER NOT NULL,
                timer       INTEGER NOT NULL,
                requires    TEXT NOT NULL,
                effects     TEXT NOT NULL,
                description TEXT NOT NULL,
                PRIMARY KEY (aa, rank)
            );
CREATE TABLE npc_levels (
                npc        TEXT NOT NULL,
                npc_key    TEXT NOT NULL,
                zone_short TEXT NOT NULL,
                level      INTEGER NOT NULL,
                seen       INTEGER NOT NULL
            );
CREATE TABLE zone_points (
                zone_short    TEXT NOT NULL,
                idx           INTEGER NOT NULL,
                to_zone       TEXT NOT NULL,
                to_zone_short TEXT NOT NULL,
                x             REAL NOT NULL,
                y             REAL NOT NULL,
                z             REAL NOT NULL
            );
CREATE TABLE zone_doors (
                zone_short    TEXT NOT NULL,
                model         TEXT NOT NULL,
                point         INTEGER NOT NULL,
                to_zone       TEXT NOT NULL,
                to_zone_short TEXT NOT NULL,
                x             REAL NOT NULL,
                y             REAL NOT NULL,
                z             REAL NOT NULL
            );
CREATE TABLE calendar (
                id        INTEGER PRIMARY KEY,
                event     INTEGER NOT NULL,
                name      TEXT NOT NULL,
                category  INTEGER NOT NULL,
                kind      INTEGER NOT NULL,
                tz        TEXT NOT NULL,
                start     TEXT NOT NULL,
                "end"     TEXT NOT NULL
            );
CREATE TABLE first_seen (
                kind       TEXT NOT NULL,
                name_key   TEXT NOT NULL,
                skill_key  TEXT NOT NULL DEFAULT '',
                first_seen INTEGER NOT NULL,
                PRIMARY KEY (kind, name_key, skill_key)
            );
CREATE TABLE zone_teleports (
                zone_short    TEXT NOT NULL,
                npc           TEXT NOT NULL,
                to_zone       TEXT NOT NULL,
                to_zone_short TEXT NOT NULL,
                phrase        TEXT NOT NULL
            );
CREATE INDEX expzone_exp
                ON expansion_zones(expansion);
CREATE INDEX drop_zones_zone ON drop_zones(zone_key);
CREATE INDEX creatures_name ON creatures(name_key);
CREATE INDEX creatures_zone ON creatures(zone_key);
CREATE INDEX melee_name ON creature_melee(name_key);
CREATE INDEX quests_zone ON quests(zone_key);
CREATE INDEX quest_items_item ON quest_items(base_key);
CREATE INDEX aa_cat ON aa(category, class);
CREATE INDEX aa_obs_name ON aa_observed(name_key);
CREATE INDEX faction_by_npc ON faction_hits(creature_key);
CREATE INDEX faction_by_fac ON faction_hits(faction_key);
CREATE INDEX spells_name ON spells(name_key);
CREATE INDEX spell_class_lvl
                ON spell_classes(class, level);
CREATE INDEX turnin_by_npc ON turnins(npc_key);
CREATE INDEX turnin_by_item ON turnins(base_key);
CREATE INDEX turnin_by_fac ON turnins(faction_key);
CREATE INDEX markers_zone ON markers(zone_short);
CREATE INDEX markers_name ON markers(name_key);
CREATE INDEX zone_short_key
                ON zone_shortnames(zone_key);
CREATE INDEX consider_npc ON considers(creature_key);
CREATE INDEX obs_recipes_product ON observed_recipes(base_key);
CREATE INDEX obs_recipes_skill   ON observed_recipes(skill_key);
CREATE INDEX obs_comps_item ON observed_components(base_key);
CREATE INDEX patches_by_date ON patches(date);
CREATE INDEX patch_spells_by_spell
                ON patch_spells(spell_id);
CREATE INDEX spells_loose ON spells(loose_key);
CREATE INDEX spells_upgrade
                 ON spells(upgrade_of);
CREATE INDEX spells_expansion
                 ON spells(expansion);
CREATE INDEX item_cat_key
                 ON item_catalogue(base_key);
CREATE INDEX item_cat_name
                 ON item_catalogue(name_key);
CREATE INDEX item_cat_fx
                 ON item_catalogue_effects(spell_id);
CREATE INDEX spells_line ON spells(line);
CREATE INDEX factions_name ON factions(name_key);
CREATE INDEX ach_cat
                 ON achievement_catalogue(category);
CREATE INDEX ach_name
                 ON achievement_catalogue(name_key);
CREATE INDEX spells_browse ON spells(class_count, (CASE WHEN min_level = 0 OR min_level >= 250 THEN 1 ELSE 0 END),
                 min_level DESC, name, id);
CREATE INDEX item_index_browse
                ON item_index(looted DESC, creatures DESC, name ASC);
CREATE INDEX drops_item ON drops(ruleset, item_key);
CREATE INDEX drops_npc  ON drops(ruleset, npc_key);
CREATE INDEX vendors_item ON vendors(item_key);
CREATE INDEX recipes_product ON recipes(product_key);
CREATE INDEX recipes_skill   ON recipes(skill_key);
CREATE INDEX recipes_id      ON recipes(id);
CREATE INDEX components_item ON recipe_components(item_key);
CREATE INDEX item_facts_item ON item_facts(base_key);
CREATE INDEX item_effect_spell
                ON item_effects(spell_key);
CREATE INDEX item_effect_item
                ON item_effects(base_key);
CREATE INDEX item_ids_key ON item_ids(base_key);
CREATE INDEX drops_base   ON drops(base_key);
CREATE INDEX vendors_base ON vendors(base_key);
CREATE INDEX comps_base   ON recipe_components(base_key);
CREATE INDEX recipes_base ON recipes(product_base_key);
CREATE INDEX spells_category ON spells(category);
CREATE INDEX quest_locations_quest ON quest_locations(quest_key);
CREATE INDEX quest_locations_zone ON quest_locations(zone_key);
CREATE INDEX quest_kills_quest ON quest_kills(quest_key);
CREATE INDEX npc_spots_npc ON npc_spots(npc_key, zone_short);
CREATE INDEX quest_npcs_quest ON quest_npcs(quest_key);
CREATE INDEX quest_npcs_npc ON quest_npcs(npc_key);
CREATE INDEX aa_abilities_name ON aa_abilities(name_key);
CREATE INDEX npc_levels_npc ON npc_levels(npc_key);
CREATE INDEX zone_points_zone ON zone_points(zone_short);
CREATE INDEX zone_doors_zone ON zone_doors(zone_short);
CREATE TRIGGER spells_fts_ai AFTER INSERT ON spells BEGIN
                 INSERT INTO spells_fts(rowid, name_key) VALUES (new.rowid, new.name_key);
             END;
CREATE TRIGGER spells_fts_ad AFTER DELETE ON spells BEGIN
                 INSERT INTO spells_fts(spells_fts, rowid, name_key)
                 VALUES ('delete', old.rowid, old.name_key);
             END;
CREATE TRIGGER spells_fts_au AFTER UPDATE ON spells BEGIN
                 INSERT INTO spells_fts(spells_fts, rowid, name_key)
                 VALUES ('delete', old.rowid, old.name_key);
                 INSERT INTO spells_fts(rowid, name_key) VALUES (new.rowid, new.name_key);
             END;
CREATE VIRTUAL TABLE spells_fts USING fts5(
                 name_key, content='spells', content_rowid='rowid',
                 tokenize='trigram');
/* spells_fts(name_key) */
