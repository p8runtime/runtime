<?php
// escapeshellarg() and escapeshellcmd(): quotes with and without a pair, the
// characters a shell reads, and characters of more than one byte, whole and
// cut short. Nothing is run.
foreach (["it's", "a,b", "a'b\"c'd\"", "\"a'b\"", "'a\"b'", "'''", "a\nb", "#&;`|*?~<>^()[]{}\$\\", "0é1é;é'é", "'é1é;é'", "\"é1é;é'\"",
    "\xc3;", "\xc3\xa9;", "\xe2\x82;", "\xe2\x82\xac0", "\xff;", "\x80'", "\xf0\x9f\x98\x80\n", "\xed\xa0\x80;", "\xf4\x90\x80\x80;", "\xc0\xaf;", ''] as $s) {
    echo addcslashes($s, "\0..\37\177..\377"), "\n  ", bin2hex(escapeshellarg($s)), "\n  ", bin2hex(escapeshellcmd($s)), "\n";
}

// Every string of up to four of these bytes, and every pair of bytes.
$bytes = ["'", '"', ';', ',', '\\', '0', 'a', "\n", "\x81", "\xa9", "\xbf", "\xc3", "\xe2", "\xf0", "\xff"];
$all = [''];
for ($n = 0, $last = ['']; $n < 4; $n++) {
    $next = [];
    foreach ($last as $s) {
        foreach ($bytes as $b) {
            $next[] = $s . $b;
        }
    }
    $all = array_merge($all, $last = $next);
}
for ($a = 1; $a < 256; $a++) {
    for ($b = 1; $b < 256; $b++) {
        $all[] = chr($a) . chr($b) . ';';
    }
}
// The start of every sequence of two to six bytes, with the lowest and the
// highest bytes after it, whole and one byte short.
for ($n = 2; $n <= 6; $n++) {
    for ($a = 0xC0; $a < 256; $a++) {
        for ($b = 0x80; $b < 0xC0; $b++) {
            foreach (["\x80", "\xbf"] as $rest) {
                $s = chr($a) . chr($b) . str_repeat($rest, $n - 2);
                array_push($all, "$s;", "$s'", substr($s, 0, -1) . ';');
            }
        }
    }
}
echo count($all), ' ', md5(implode("\0", array_map('escapeshellarg', $all))), ' ', md5(implode("\0", array_map('escapeshellcmd', $all))), "\n";
