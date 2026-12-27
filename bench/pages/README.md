# Page tests: WordPress and Laravel pages, p8 beside PHP

One resident worker of each engine answers the same pages: PHP 8.6 under PHP-FPM (one child, OPcache on) and
`p8 serve --workers 1` with its package, or a native executable's `serve`. A page counts only if the answer is PHP's.

## What is asked

| name | page |
|---|---|
| `wp-front`, `wp-post`, `wp-search` | WordPress's front page, one post, a search |
| `laravel-plain` | a closure route that answers `hello` (Laravel's own work per request) |
| `laravel-posts` | a page of 15 posts from the database, with authors and comment counts, in Blade |
| `laravel-json` | 20 posts from the database, with authors, as JSON |
| `static` | a file, no PHP: what of p8's figure is HTTP (p8 only) |

Both applications use SQLite, opened by each request on either engine, so no connection is reused. The Laravel
application is `app/` (its versions are `app/composer.lock`'s) with sessions and cache in the database.

## What is compared before anything is counted

Status, headers, body and the database's rows afterwards, of **every** request, with PHP's. Only these are normalised:
times in seconds, cookies' values and ages, and p8's name after PHP's in `X-Powered-By`. A page that differs has no number.

## What is counted

Per request: CPU time (user and kernel), and in user mode cycles, instructions, branch misses and page faults, by `perf
stat` on the worker; the response time is the client's. The median of the rounds, with the lowest and highest.

- **First request:** a fresh process, 5 times. Never averaged into anything.
- **Warm:** 30 requests discarded, then 100 counted, in 3 rounds; the engines take turns going first.
- The table says "same" when two engines' ranges overlap.
- Every run starts from the same database. The worker is pinned to one core, the client and `perf` run on others.
- p8's figure includes reading and answering HTTP; PHP's includes FastCGI but no web server (`static` shows the size).
- p8 looks at each source file of every request (its size, times and inode) to see whether it changed. PHP's OPcache is at
  its defaults, which look at a file's time at most every 2 seconds.
- Compare the engines on Laravel by instructions. Its pages save a session, and PHP's SQLite does that with a rollback
  journal (four syncs to disk a request), p8's with a write-ahead log (one): that wait is most of the response time, and
  the kernel's part of it is in the CPU time.
- On a first request PHP compiles the source; p8 starts from its package, compiled beforehand.
- The main column is PHP with JIT off; PHP with JIT on is an extra one.
- While a CI job runs on the machine the runs wait, and one it started beside is taken again.

## Running them

Needs PHP 8.6 with FPM, OpenSSL, intl and curl, Python 3 and `perf`; a machine nothing else is using.

```
composer install --no-dev                   # in <folder>/laravel, with app/composer.json and app/composer.lock
setup.sh <folder> <php> <WordPress kit>     # the two sites and their databases
p8 compile <folder>/wp
p8 compile <folder>/laravel --package <folder>/laravel/public/.p8/package
pages.py config.json settle                 # the state every run starts from
pages.py config.json check
pages.py config.json run > run.jsonl
pages.py table run.jsonl
```

The WordPress kit is a folder with an installed site in `site/` (SQLite) and its database as `pristine.sqlite`; on addis,
`~/p8-perf/wp`. The config's keys are in `pages.py`. For a native executable, `"bin"` may hold `{site}` (`wp`, `laravel`).

`callgrind.py` counts a warm page's instructions by function, `record.py` samples it with `perf record`.
