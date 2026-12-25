"""教材を LoKr 用に変換する。本家の「Preprocess For: LoKr」と同じ内容を、学習コマンドの変換で行う。

使い方: python lokr_preprocess.py <ACE-Step-1.5 の場所> <train.py に渡す引数…>
"""

import os
import runpy
import sys

root = sys.argv[1]
sys.path.insert(0, root)

import torch
from acestep.training.dataset_builder_modules import preprocess_context, preprocess_encoder

load, encode, context = torch.load, preprocess_encoder.run_encoder, preprocess_context.build_context_latents
song = None


def remember(*a, **k):
    """いま変換している曲の音(潜在表現)を覚えておく。"""
    global song
    data = load(*a, **k)
    if isinstance(data, dict) and "target_latents" in data:
        song = data["target_latents"]
    return data


def with_song(model, **k):
    """曲そのものを、参考にする音として渡す。"""
    return encode(model, **k, refer_audio_hidden_states_packed=song, refer_audio_order_mask=torch.zeros(1, dtype=torch.long))


def from_song(silence, length, device, dtype):
    """無音ではなく、曲そのものを下地にする。"""
    return context(silence, length, device, dtype, src_latents=song)


torch.load, preprocess_encoder.run_encoder, preprocess_context.build_context_latents = remember, with_song, from_song
train = os.path.join(root, "train.py")
sys.argv = [train, *sys.argv[2:]]
runpy.run_path(train, run_name="__main__")
