# The eqdb flood jail

fail2ban is already running on the droplet. This adds one jail that caps how
fast a single address may pull from `eqdb.hammackj.com`.

It is not a security control. Everything served is public reference data and
there is nothing to log in to. It exists because the site runs on one SQLite
connection behind one mutex, so a client going flat out is felt by everybody
else on the box.

## Where these files are

This repository is not checked out on the droplet, so the copies you run
against live beside the site:

    /srv/eqdb/fail2ban/

`deploy.sh` refreshes them on every run, so editing them here and deploying
is enough — but installing them into `/etc` still needs a root step, because
the `deploy` user has no sudo.

## Test before enabling

`fail2ban-regex` runs the filter against the real log and prints what it
matched, without changing anything. Do this first — a filter that matches
nothing is a jail that does nothing, and both look identical from outside.

```sh
sudo cp /srv/eqdb/fail2ban/eqdb-flood.conf /etc/fail2ban/filter.d/
sudo fail2ban-regex /var/log/caddy/eqdb.hammackj.com.log \
                    /etc/fail2ban/filter.d/eqdb-flood.conf
```

What to look for:

- **Matched lines** should be nearly the line count of the file. This filter
  matches every request on purpose; the counting is the jail's job.
- **Missed lines** should be the startup and error lines, not requests.
- **Date template hits** must not be zero. If fail2ban cannot read the
  timestamps it falls back to the time it read the line, and `findtime`
  stops meaning anything.

## Enable

```sh
sudo cp /srv/eqdb/fail2ban/jail.local /etc/fail2ban/jail.d/eqdb.local
sudo systemctl reload fail2ban
sudo fail2ban-client status eqdb-flood
```

## Add your own address first

The blog's build fetches this API a few hundred times in a run to bake its
tooltips. That is exactly the shape the jail watches for, so the first full
seeding run would ban the person who owns the site.

Put the address that build runs from into `ignoreip`:

```sh
sudo fail2ban-client set eqdb-flood addignoreip <your.home.ip>
```

That is not persistent. For a permanent entry, add it to the `ignoreip` line
in `/etc/fail2ban/jail.d/eqdb.local` and reload.

## If it bans somebody it should not

```sh
sudo fail2ban-client status eqdb-flood          # who is in
sudo fail2ban-client set eqdb-flood unbanip 1.2.3.4
```

Bans last fifteen minutes. That is short on purpose: the likeliest thing to
trip this is a badly written scraper or one of our own scripts, and an
hour-long ban on a reader who did nothing wrong is worse than a few more
minutes of load.

## Where the numbers came from

Measured on the box, 20 concurrent clients:

| route | throughput | per request |
|---|---|---|
| `/api/g/{game}/spell/{id}` | 2,530/s | 0.4 ms |
| `/g/{game}/spell/{id}` | 83/s | 12 ms |
| `/g/{game}/spells?q=…` | 22/s | 49 ms |

The API is the cheapest thing here, about thirty times lighter than the page
it mirrors. The expensive route is the spell-list search, a `LIKE '%x%'` scan
over 71,000 rows. The jail is sized against that one.

600 requests a minute is ten a second: above anybody reading, below anybody
mirroring.

## The better fix

This caps the symptom. The cause is that every request serialises on one
connection, so one slow query blocks everything including the cheap routes.
A read-only connection pool removes the whole class of problem and would
make this jail close to unnecessary.
