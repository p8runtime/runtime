<?php
// Several writes to one open session: the file holds the last one alone,
// whether it is shorter than the one before it, longer or empty (#629).
ob_start();
ini_set('session.gc_probability', '0');
ini_set('session.cache_limiter', '');
ini_set('session.use_strict_mode', '0');
$dir = sys_get_temp_dir() . '/p8_session_write_twice_' . getmypid();
mkdir($dir);
session_save_path($dir);

class Handler extends SessionHandler {}
$handler = new Handler;
session_set_save_handler($handler, false);
file_put_contents("$dir/sess_there", 'a|s:20:"from an earlier run.";');
foreach (['new', 'there'] as $id) {
    echo "== $id\n";
    session_id($id);
    session_start();
    foreach (['x|s:6:"longer";', 'y|i:1;', 'z|s:12:"longer again";', '', 'y|i:2;'] as $data) {
        var_dump($handler->write($id, $data));
        var_dump(file_get_contents("$dir/sess_$id"));
    }
    var_dump($handler->read($id));
    $_SESSION = ['end' => 1];
    session_write_close();
    var_dump(file_get_contents("$dir/sess_$id"));
}

foreach (glob("$dir/sess_*") as $f) {
    unlink($f);
}
rmdir($dir);
