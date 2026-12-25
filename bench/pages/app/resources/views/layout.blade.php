<!DOCTYPE html>
<html lang="{{ str_replace('_', '-', app()->getLocale()) }}">
<head>
    <meta charset="utf-8">
    <title>@yield('title', config('app.name'))</title>
</head>
<body>
<nav>
    <a href="{{ url('/posts') }}">Posts</a>
    <a href="{{ url('/api/posts') }}">API</a>
</nav>
<main>
@yield('content')
</main>
</body>
</html>
