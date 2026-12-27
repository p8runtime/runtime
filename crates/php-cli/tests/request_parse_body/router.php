<?php
// Declines every request, after what its `router` asks for.
switch ($_GET['router'] ?? '') {
    case 'parse': request_parse_body(); break;
    case 'some': fread(fopen('php://input', 'r'), 3); break;
    case 'upload': file_put_contents(__DIR__ . '/last', request_parse_body()[1]['f']['tmp_name']); break;
    case 'note': file_put_contents(__DIR__ . '/last', $_FILES['f']['tmp_name']); break;
    case 'post': $_POST['x'] = 'from the router'; break;
}
return false;
