<?php
// What is left of a pipe or a socket: nothing yet is not the end, with a length or without one.
function show($what, $s, $v) { echo $what, ': ', json_encode($v), ' eof ', json_encode(feof($s)), "\n"; }
function until($what, $s, $read) { for ($got = '', $i = 0; $got === '' && !feof($s) && $i < 500; $i++) { $got = $read($s); usleep(10000); } show($what, $s, $got); }
$ways = [
    'length' => fn($s) => stream_get_contents($s, 10), 'no length' => fn($s) => stream_get_contents($s), 'negative' => fn($s) => stream_get_contents($s, -1),
    'copy' => function ($s) { $t = fopen('php://memory', 'w+'); stream_copy_to_stream($s, $t); rewind($t); return stream_get_contents($t); },
    'copy length' => function ($s) { $t = fopen('php://memory', 'w+'); stream_copy_to_stream($s, $t, 10); rewind($t); return stream_get_contents($t); },
    'fread' => fn($s) => fread($s, 10), 'fgets' => fn($s) => (string) fgets($s),
];
foreach ($ways as $way => $read) {
    $p = proc_open(['cat'], [['pipe', 'r'], ['pipe', 'w']], $pipes); [$in, $out] = $pipes; stream_set_blocking($out, false);
    show("pipe, $way, quiet", $out, $read($out)); show("pipe, $way, quiet again", $out, $read($out));
    fwrite($in, "data\n"); fflush($in); until("pipe, $way, data", $out, $read); show("pipe, $way, quiet after", $out, $read($out));
    fwrite($in, "0123456789abc\n"); fclose($in);
    for ($got = '', $i = 0; !feof($out) && $i < 500; $i++) { $got .= $read($out); usleep(1000); } show("pipe, $way, to the end", $out, $got); show("pipe, $way, closed", $out, $read($out));
    fclose($out); proc_close($p);
}
// A server's side of a connection, by the socket functions where the stream ones are missing.
$streams = function_exists('stream_socket_server');
if ($streams) { $server = stream_socket_server('tcp://127.0.0.1:0'); $port = (int) explode(':', stream_socket_get_name($server, false))[1]; }
else { $server = socket_create(AF_INET, SOCK_STREAM, SOL_TCP); socket_bind($server, '127.0.0.1', 0); socket_listen($server); socket_getsockname($server, $host, $port); }
$accept = fn() => $streams ? stream_socket_accept($server) : socket_accept($server); $send = fn($s, $data) => $streams ? fwrite($s, $data) : socket_write($s, $data); $close = fn($s) => $streams ? fclose($s) : socket_close($s);
foreach ($ways as $way => $read) {
    $c = fsockopen('127.0.0.1', $port); $s = $accept(); stream_set_blocking($c, false);
    show("socket, $way, quiet", $c, $read($c)); show("socket, $way, quiet again", $c, $read($c));
    $send($s, "data\n"); until("socket, $way, data", $c, $read); show("socket, $way, quiet after", $c, $read($c));
    $send($s, "0123456789abc\n"); $close($s);
    for ($got = '', $i = 0; !feof($c) && $i < 500; $i++) { $got .= $read($c); usleep(1000); } show("socket, $way, to the end", $c, $got); show("socket, $way, closed", $c, $read($c));
    fclose($c);
}
// Blocking: all of the length, however it arrives, or up to the end.
$p = proc_open(['sh', '-c', 'printf ab; sleep 0.2; printf cdef; sleep 0.2; printf gh'], [1 => ['pipe', 'w']], $pipes);
show('blocking pipe, 4', $pipes[1], stream_get_contents($pipes[1], 4)); show('blocking pipe, 0', $pipes[1], stream_get_contents($pipes[1], 0)); show('blocking pipe, 10', $pipes[1], stream_get_contents($pipes[1], 10)); proc_close($p);
$p = proc_open(['sh', '-c', 'printf ab; sleep 0.2; printf cdef'], [1 => ['pipe', 'w']], $pipes); show('blocking pipe, exactly', $pipes[1], stream_get_contents($pipes[1], 6)); show('then', $pipes[1], stream_get_contents($pipes[1], 6)); proc_close($p);
// A blocking read that times out.
foreach (['length', 'no length', 'copy'] as $way) {
    $c = fsockopen('127.0.0.1', $port); $s = $accept(); stream_set_timeout($c, 0, 50000); $send($s, 'part');
    show("timeout, $way", $c, $ways[$way]($c)); $send($s, 'more'); $close($s); show("timeout, $way, then", $c, $ways[$way]($c)); fclose($c);
}
