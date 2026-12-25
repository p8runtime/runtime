<?php
// How a connection escapes strings, through mysqli and PDO, in each of the
// two SQL modes: argv[1] is the port of the server on this machine.
// (tests/mysqlnd_escape.rs runs it, and shows what the server was sent.)
error_reporting(E_ALL & ~E_DEPRECATED);
$port = (int) $argv[1];
$strings = ["a'b\\c\"d\n\0", "\x81'", "\x81\x30\x81'", "\x81\x5c\x81\x30\x81\x30'", "\xa5\x5c'", "\xe0\xa0'", "\xf0\x90\x80'", "\xc3\xa9'"];

function my(string $what, mysqli $m): void {
    global $strings;
    foreach ($strings as $s) {
        $r = bin2hex($m->real_escape_string($s));
        echo "$what ", bin2hex($s), " $r";
        // The other three names of the same function.
        foreach ([$m->escape_string($s), mysqli_real_escape_string($m, $s), mysqli_escape_string($m, $s)] as $o) {
            echo bin2hex($o) === $r ? '' : ' OTHER ' . bin2hex($o);
        }
        echo "\n";
    }
}

function pdo(string $what, PDO $p): void {
    global $strings;
    foreach ($strings as $s) {
        echo "$what ", bin2hex($s), ' ', bin2hex($p->quote($s)), ' ', bin2hex($p->quote($s, PDO::PARAM_LOB)),
            ' ', bin2hex($p->quote($s, PDO::PARAM_STR | PDO::PARAM_STR_NATL)), "\n";
    }
    $q = $p->prepare('SELECT ?');
    foreach ($strings as $s) {
        $q->execute([$s]);
    }
}

foreach (['utf8mb4', 'utf8', 'gb18030', 'gbk', 'big5', 'sjis', 'latin1'] as $set) {
    $m = new mysqli('127.0.0.1', 'u', 'p', '', $port);
    $m->set_charset($set);
    my("mysqli $set at the start", $m);
    $m->query("SET sql_mode='NO_BACKSLASH_ESCAPES'");
    my("mysqli $set mode on", $m);
    $m->query("SET sql_mode=''");
    my("mysqli $set mode off", $m);
    $m->close();

    $p = new PDO("mysql:host=127.0.0.1;port=$port;charset=$set", 'u', 'p', [PDO::ATTR_EMULATE_PREPARES => true]);
    pdo("pdo $set at the start", $p);
    $p->exec("SET sql_mode='NO_BACKSLASH_ESCAPES'");
    pdo("pdo $set mode on", $p);
    $p->exec("SET sql_mode=''");
    pdo("pdo $set mode off", $p);
    $p = null;
}
