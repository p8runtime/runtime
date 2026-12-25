<?php
// The files handler takes only ids of A-Z, a-z, 0-9, "-" and ",", in every
// method that uses the id's file: strict mode makes a new id for another
// one, whether or not there is a file of that name, and destroy() refuses it.
ob_start();
ini_set('session.gc_probability', '0');
ini_set('session.cache_limiter', '');
$dir = sys_get_temp_dir() . '/p8_session_id_check_' . getmypid();
mkdir($dir);
session_save_path($dir);

echo "== strict mode\n";
ini_set('session.use_strict_mode', '1');
foreach (['has-file', 'no-file', 'has.file', 'no.file'] as $id) {
    if (str_starts_with($id, 'has')) {
        touch("$dir/sess_$id");
    }
    session_id($id);
    echo $id, ': ';
    var_dump(session_start(), session_id() === $id);
    session_write_close();
}
ini_set('session.use_strict_mode', '0');

echo "== destroy()\n";
class Handler extends SessionHandler {}
$handler = new Handler;
session_set_save_handler($handler, false);
foreach (['has-file', 'has.file'] as $id) {
    session_id('open');
    session_start();
    echo $id, ': ';
    var_dump($handler->destroy($id));
    clearstatcache();
    var_dump(file_exists("$dir/sess_$id"));
    session_abort();
}

foreach (glob("$dir/sess_*") as $f) {
    unlink($f);
}
rmdir($dir);
