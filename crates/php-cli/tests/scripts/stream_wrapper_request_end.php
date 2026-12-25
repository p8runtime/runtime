<?php
// What runs when a script ends with streams of a wrapper open: shutdown
// functions, destructors, the output buffers, then the streams close, the
// last opened first, one in a cycle and one in a static variable too.
class Wrapper {
    public $context;
    private $name;
    function stream_open($path) { $this->name = $path; return true; }
    function stream_write($data) { echo "[write $this->name $data]\n"; return strlen($data); }
    function stream_flush() { echo "[flush $this->name]\n"; return true; }
    function stream_close() { echo "[close $this->name]\n"; }
    function __destruct() { echo "[wrapper $this->name]\n"; }
}
class Holder {
    public $me;
    public $h;
    function __construct(public $name) {}
    function __destruct() { echo "[holder $this->name]\n"; }
}
stream_wrapper_register('wrapped', 'Wrapper');
$global = fopen('wrapped://global', 'w');
fwrite($global, 'x');
$cycle = new Holder('in a cycle');
$cycle->me = $cycle;
$cycle->h = fopen('wrapped://cycle', 'w');
$plain = new Holder('plain');
function keep() { static $kept; $kept = fopen('wrapped://static', 'w'); }
keep();
$closure = function () use (&$closure, $global) {};
register_shutdown_function(function () { echo "[shutdown]\n"; });
ob_start(function ($buffer) { return '(buffer: ' . trim($buffer) . ")\n"; });
echo "last\n";
exit;
