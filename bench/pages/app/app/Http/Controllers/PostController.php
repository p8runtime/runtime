<?php

namespace App\Http\Controllers;

use App\Models\Post;
use Illuminate\Http\JsonResponse;
use Illuminate\View\View;

class PostController extends Controller
{
    public function index(): View
    {
        return view('posts', ['posts' => Post::with('author')->withCount('comments')->latest('published_at')->paginate(15)]);
    }

    public function json(): JsonResponse
    {
        return response()->json(Post::with('author:id,name')->latest('published_at')->limit(20)->get()->map(fn (Post $post) => [
            'id' => $post->id,
            'title' => $post->title,
            'author' => $post->author->name,
            'published_at' => $post->published_at->toIso8601String(),
        ]));
    }
}
