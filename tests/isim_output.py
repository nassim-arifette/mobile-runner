"""Offline tests for the per-launch output buffer. No simulator is started."""
from pathlib import Path
import socket
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))
from isim_bridge import AppOutput, Device


class OutputTest(unittest.TestCase):
    def setUp(self):
        self.device = Device(".", "isim", "iphone15")
        self.device.ready = True
        self.addCleanup(self.device.close)

    def open_writer(self):
        reader, writer = socket.socketpair()
        self.device.output = AppOutput(reader)
        self.addCleanup(writer.close)
        writer.settimeout(3)
        return writer

    def logs(self, lines=80):
        return self.device.call("logs", {"lines": lines})["logs"]

    def test_long_lines_and_crash_tail(self):
        with self.open_writer() as writer:
            writer.sendall(b"old message\n" + b"x" * (16 * AppOutput.LIMIT))
            writer.sendall(b"\nfirst\r\nsecond\n\xffunfinished")
        self.device.close(keep_output=True)
        self.assertFalse(self.device.output.worker.is_alive())
        self.assertEqual(len(self.device.output.data), AppOutput.LIMIT)
        self.assertEqual(self.logs(2), "second\n\ufffdunfinished")
        for lines in (0, 1001, True):
            with self.assertRaises(ValueError):
                self.logs(lines)

    def test_output_isolated_on_close_and_relaunch(self):
        with self.assertRaisesRegex(RuntimeError, "launch an app"):
            self.logs()
        writer = self.open_writer()
        writer.sendall(b"previous launch")
        old = self.device.output
        self.device.close()  # An inherited writer is still open.
        self.assertFalse(old.worker.is_alive())
        self.assertIsNone(self.device.output)
        with self.open_writer() as writer:
            with self.assertRaisesRegex(RuntimeError, "no stdout"):
                self.logs()
            writer.sendall("réponse".encode())
        self.device.output.finish()
        self.assertEqual(self.logs(), "réponse")


if __name__ == "__main__":
    unittest.main()
