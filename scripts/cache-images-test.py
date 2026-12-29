#!/usr/bin/env python3
"""NFR-52 / OPS-11: verify cold and offline loads before handing bytes to Podman."""
import hashlib
import importlib.util
import json
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import urllib.error

spec = importlib.util.spec_from_file_location("cache_images", Path(__file__).with_name("cache-images.py"))
images = importlib.util.module_from_spec(spec)
spec.loader.exec_module(images)


class CacheTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.cache = Path(directory.name) / "cache"
        self.blobs = {}

        def blob(data):
            raw = json.dumps(data).encode()
            digest = "sha256:" + hashlib.sha256(raw).hexdigest()
            self.blobs[digest] = raw
            return {"digest": digest}

        self.layer = blob("layer")
        self.config = blob({"os": "linux", "architecture": "arm64"})
        self.manifest = blob({"layers": [self.layer], "config": self.config})
        self.index = blob({"manifests": [
            {"platform": {"os": "linux", "architecture": "amd64"}, "digest": "unused"},
            dict(self.manifest, platform={"os": "linux", "architecture": "arm64"}),
        ]})
        self.image = dict(self.index, registry="public.ecr.aws", repository="demo",
                          reference="public.ecr.aws/demo:19@" + self.index["digest"])
        podman = patch.object(images.subprocess, "run")
        self.run_podman = podman.start()
        self.addCleanup(podman.stop)

    def fetch(self, url, dest, token=None):
        if token is None:
            dest.write_bytes(b'{"token":"test"}')
        else:
            self.assertEqual(token, "test")
            dest.write_bytes(self.blobs[url.split("/")[-1]])

    def load(self, offline=True):
        return images.load_image(self.image, "arm64", self.cache, offline)

    def test_cold_then_warm_load_selects_the_native_image(self):
        def podman(command, **kwargs):
            if command[1] == "load":
                with tarfile.open(command[-1]) as tar:
                    index = json.load(tar.extractfile("index.json"))
                    native, = index["manifests"]
                    self.assertEqual(native["digest"], self.manifest["digest"])
                    for item in [self.manifest, self.config, self.layer]:
                        digest = item["digest"]
                        self.assertEqual(tar.extractfile("blobs/sha256/" + digest[7:]).read(), self.blobs[digest])
            else:
                self.assertEqual(command, ["podman", "image", "exists", self.config["digest"][7:]])

        self.run_podman.side_effect = podman
        with patch.object(images, "download", self.fetch):
            self.assertEqual(self.load(False), self.config["digest"][7:])
        with patch.object(images, "download", side_effect=AssertionError("warm load contacted ECR")):
            self.assertEqual(self.load(False), self.load())
        self.assertEqual(self.run_podman.call_count, 6)

    def test_bad_cache_fails_before_load(self):
        with self.assertRaisesRegex(ValueError, "missing offline"):
            self.load()
        for digest, raw in self.blobs.items():
            (self.cache / digest[7:]).write_bytes(raw)
        for digest, raw in self.blobs.items():
            path = self.cache / digest[7:]
            path.write_bytes(raw + b" ")
            with self.assertRaisesRegex(ValueError, "wrong digest"):
                self.load()
            path.write_bytes(raw)
        self.run_podman.assert_not_called()

    def test_wrong_platform_and_bad_download_never_load(self):
        with patch.object(images, "download", self.fetch):
            with self.assertRaises(ValueError):
                images.load_image(self.image, "other", self.cache, False)
            self.blobs[self.layer["digest"]] = b"wrong"
            with self.assertRaisesRegex(ValueError, "wrong digest"):
                self.load(False)
        self.assertFalse((self.cache / self.layer["digest"][7:]).exists())
        self.run_podman.assert_not_called()

    def test_rate_limit_has_bounded_backoff(self):
        url = "https://example.invalid/"
        limited = urllib.error.HTTPError(url, 429, "rate limit", {}, None)
        with patch.object(images.urllib.request, "urlopen", side_effect=limited) as fetch, \
                patch.object(images.time, "sleep") as sleep:
            with self.assertRaises(urllib.error.HTTPError):
                images.download(url, self.cache)
        self.assertEqual(fetch.call_count, 4)
        self.assertEqual([c.args[0] for c in sleep.call_args_list], [2, 5, 15])


if __name__ == "__main__":
    unittest.main()
