<?php
// gc_native_state.php for the curl, zip and sockets extensions.
class Node { public $h; public $name = 'node'; public $more; }

function check(string $name, callable $make, bool $count = true): void {
    $o = new Node;
    $make($o);
    $weak = WeakReference::create($o);
    $h = $o->h;
    unset($o);
    gc_collect_cycles();
    $kept = $weak->get()?->name ?? 'GONE';
    unset($h);
    $n = gc_collect_cycles();
    echo str_pad($name, 34), ' in use: ', $kept, ', then ', $weak->get() === null ? 'freed' : 'KEPT', $count ? " ($n)" : '', "\n";
}

foreach (['CURLOPT_WRITEFUNCTION', 'CURLOPT_HEADERFUNCTION', 'CURLOPT_READFUNCTION', 'CURLOPT_XFERINFOFUNCTION', 'CURLOPT_PRIVATE'] as $option) {
    check($option, function ($o) use ($option) {
        $o->h = curl_init();
        curl_setopt($o->h, constant($option), $option === 'CURLOPT_PRIVATE' ? $o : static fn() => $o);
    });
}
check('CurlHandle, cloned', function ($o) {
    $c = curl_init();
    curl_setopt($c, CURLOPT_WRITEFUNCTION, static fn() => $o);
    $o->h = [$c, clone $c];
});
check('CurlMultiHandle', function ($o) {
    $c = curl_init();
    curl_setopt($c, CURLOPT_PRIVATE, $o);
    $o->h = curl_multi_init();
    curl_multi_add_handle($o->h, $c);
});
check('CurlShareHandle', function ($o) {
    $c = curl_init();
    curl_setopt($c, CURLOPT_SHARE, curl_share_init());
    curl_setopt($c, CURLOPT_PRIVATE, $o);
    $o->h = $c;
}, false);

// (PHP does not look in an archive, so the cycle is beside it.)
$file = tempnam(sys_get_temp_dir(), 'p8');
$z = new ZipArchive;
$z->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$z->addFromString('a', 'b');
$given = new Node;
$z->registerProgressCallback(1.0, static function ($r) use ($given) { if ($r === 1.0) echo '    progress, ', $given->name, "\n"; });
$z->registerCancelCallback(static function () use ($given) { static $said; $said ??= print("    cancel, {$given->name}\n"); return 0; });
unset($given);
$o = new Node;
$o->h = [$o, $z];
unset($o);
echo gc_collect_cycles(), " beside a ZipArchive\n";
var_dump($z->close());
unlink($file);

check('Socket', function ($o) {
    $s = socket_create(AF_INET, SOCK_STREAM, SOL_TCP);
    socket_set_option($s, SOL_SOCKET, SO_LINGER, ['l_onoff' => 1, 'l_linger' => 0]);
    $o->h = [$s, $o];
});
