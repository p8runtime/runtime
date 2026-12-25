@extends('layout')

@section('title', 'Posts, page '.$posts->currentPage())

@section('content')
@forelse ($posts as $post)
    <article id="post-{{ $post->id }}" @class(['first' => $loop->first, 'busy' => $post->comments_count > 2])>
        <h2>{{ $post->title }}</h2>
        <p>By {{ $post->author->name }} on {{ $post->published_at->format('j F Y') }}, {{ $post->comments_count }} {{ Str::plural('comment', $post->comments_count) }}</p>
        <p>{{ Str::limit($post->body, 120) }}</p>
    </article>
@empty
    <p>No posts.</p>
@endforelse
{{ $posts->links() }}
@endsection
