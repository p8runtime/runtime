<?php
// The session settings PHP 8.6 starts with, and turning its three secure
// ones off: by ini_set() and by session_start()'s options.
ob_start();
foreach (['auto_start', 'cache_expire', 'cache_limiter', 'cookie_domain', 'cookie_httponly', 'cookie_lifetime', 'cookie_path', 'cookie_samesite',
    'cookie_secure', 'gc_divisor', 'gc_maxlifetime', 'gc_probability', 'lazy_write', 'name', 'referer_check', 'save_handler', 'save_path',
    'serialize_handler', 'sid_bits_per_character', 'sid_length', 'upload_progress.cleanup', 'upload_progress.enabled', 'upload_progress.freq',
    'upload_progress.min_freq', 'upload_progress.name', 'upload_progress.prefix', 'use_cookies', 'use_only_cookies', 'use_strict_mode', 'use_trans_sid'] as $name) {
    echo $name, ' = ', var_export(ini_get("session.$name"), true), "\n";
}

ini_set('session.gc_probability', '0');
$dir = sys_get_temp_dir() . '/p8_session_defaults_' . getmypid();
mkdir($dir);
session_save_path($dir);
function shown(string $id): void
{
    $now = session_get_cookie_params();
    echo session_id() === $id ? 'kept' : 'replaced', ', httponly ', var_export($now['httponly'], true), ', samesite ', var_export($now['samesite'], true), "\n";
    session_destroy();
}

echo "== an id no session has\n";
session_id('made-up-1');
session_start();
shown('made-up-1');

echo "== session_start() options\n";
session_id('made-up-2');
session_start(['use_strict_mode' => false, 'cookie_httponly' => false, 'cookie_samesite' => '']);
shown('made-up-2');

echo "== ini_set()\n";
foreach (['use_strict_mode' => '1', 'cookie_httponly' => '1', 'cookie_samesite' => 'Lax'] as $name => $on) {
    ini_set("session.$name", $on);
}
session_id('made-up-3');
session_start();
shown('made-up-3');
foreach (['use_strict_mode' => '0', 'cookie_httponly' => '0', 'cookie_samesite' => ''] as $name => $off) {
    var_dump(ini_set("session.$name", $off));
}
session_id('made-up-4');
session_start();
shown('made-up-4');

foreach (glob("$dir/sess_*") as $f) {
    unlink($f);
}
rmdir($dir);
