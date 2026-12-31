import unittest

import sbom


class InventoryTest(unittest.TestCase):
    tree = "mt-server v1.0.0 (/build/workspace)\nexample v0.1.1\nexample v0.1.1 (*)\n"
    lock = [
        {"name": "mt-server", "version": "1.0.0"},
        {"name": "example", "version": "0.1.1", "source": "registry", "checksum": "a" * 64},
        {"name": "unused", "version": "1.0.0", "source": "registry"},
    ]
    web = [{"name": "@sample/grid", "version": "2.3.4"}]
    deb = "libc6\t1:2.3-4\tarm64\n"

    def test_binary_and_image_scopes(self):
        app, packages = sbom.components(self.tree, self.lock, self.web, self.deb)
        self.assertEqual([p["purl"] for p in app], ["pkg:cargo/example@0.1.1", "pkg:npm/%40sample/grid@2.3.4"])
        self.assertEqual(packages[0]["purl"], "pkg:deb/debian/libc6@1%3A2.3-4?arch=arm64")
        doc = sbom.document("mtable-image", "1.0.0", "f" * 40, "arm64", app + packages, "a" * 64)
        self.assertEqual(doc["metadata"]["component"]["type"], "container")
        self.assertNotIn("/build/workspace", str(doc))

    def test_incomplete_inventory_fails(self):
        for inputs in [("", self.web, self.deb), (self.tree, [], self.deb), (self.tree, self.web, "")]:
            with self.assertRaises(ValueError):
                sbom.components(inputs[0], self.lock, *inputs[1:])
        with self.assertRaises(KeyError):
            sbom.components("unlocked v1", self.lock, self.web, self.deb)
