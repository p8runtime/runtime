#!/usr/bin/env bash
# setup.sh <folder> <php 8.6.1> <WordPress kit>: the two sites of the page tests, in <folder>/wp and <folder>/laravel.
# <folder>/laravel is already the installed application (composer install from app/composer.lock); app/ holds our own files.
# Real PHP makes the databases and Laravel's caches, once; every run starts from the saved copies (*.start).
set -e
F=$1; PHP=$2; KIT=$3; HERE=$(cd "$(dirname "$0")" && pwd)
if [ ! -e "$F/wp" ]; then
  mkdir "$F/wp"; tar cf - -C "$KIT" --exclude='._*' --exclude=.p8 site | tar xf - -C "$F/wp"
  cp "$KIT/pristine.sqlite" "$F/wp.start"
fi
cd "$F/laravel"
cp -r "$HERE/app/." . && mv env .env
rm -f database/database.sqlite; touch database/database.sqlite
rm -f bootstrap/cache/*.php
"$PHP" artisan key:generate --force -q
"$PHP" artisan migrate --force --seed -q
"$PHP" artisan optimize -q
cp database/database.sqlite "$F/laravel.start"
"$PHP" artisan --version
"$PHP" artisan route:list --except-vendor
