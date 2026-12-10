import unittest

from human_check import analyse

AI_SAMPLE = """In today's fast-paced digital world, having a robust and seamless website is absolutely essential. Furthermore, site speed has become a pivotal factor in determining your success. It is worth noting that a comprehensive guide can help you navigate the landscape.

First, you need to understand the importance of performance. Additionally, you should leverage cutting-edge tools. Moreover, you must foster a culture of optimization. The result is a transformative and holistic experience that will elevate your brand.

This is a testament to the power of meticulous engineering. The system is intricate. The process is comprehensive. The outcome is robust. Furthermore, the team is pivotal. Additionally, the results are seamless. Moreover, the approach is holistic. The impact is transformative.

Ultimately, optimizing your site is a game-changer. It is worth noting that a myriad of factors are at play. Furthermore, you should delve into the realm of performance budgets. Additionally, you need to harness the power of caching. In conclusion, the journey is seamless and the results are robust.

Not only is speed important, but it is also essential. Is speed important? Yes, it is very important. When it comes to performance, there are many factors. It's worth noting that these factors are intricate. The system is robust and the approach is holistic."""

HUMAN_SAMPLE = """# Why our checkout page was slow, and what fixed it

For eleven months our checkout took 6.4 seconds to become interactive on a Moto G Power. We knew the number because a support agent had started asking every customer who complained about the spinner to send a screen recording, and by March we had 41 of them. Two thirds showed the same thing: the page painted, then froze.

The cause was not the framework. We had spent a sprint blaming it anyway.

The real problem sat in a third-party script that loaded after our own bundle and then rewrote the payment form. On desktop it cost 200 ms. On a mid-range phone it cost 3.1 seconds, because the script blocked the main thread while the browser was still parsing our own JavaScript. If you want the short version: one vendor file, loaded at the wrong moment.

We moved it into a web worker and deferred the form rewrite until after the first paint. Interactive time fell to 1.9 seconds. Conversion on mobile rose 8.4% over the following six weeks, which is roughly what we expected and less than the vendor promised.

## What we would do differently

Measure on the phone your customers actually hold. Our lab desktop score was 96 the whole time the mobile experience was failing, and nobody looked at the field data because the lab number felt better.

Ask what a script does, not how big it is. The vendor bundle was 38 KB compressed, which is nothing. Size was never the issue."""


class HumanCheckTests(unittest.TestCase):
    def test_ai_sample_is_flagged(self):
        result = analyse(AI_SAMPLE)
        self.assertEqual(result["verdict"], "NEEDS WORK")
        codes = {i["code"] for i in result["issues"]}
        self.assertIn("stock-phrases", codes)
        self.assertIn("flat-rhythm", codes)

    def test_human_sample_passes(self):
        result = analyse(HUMAN_SAMPLE)
        self.assertEqual(result["verdict"], "PASS", result["issues"])
        self.assertGreaterEqual(result["score"], 70)

    def test_human_sample_has_no_failures(self):
        result = analyse(HUMAN_SAMPLE)
        self.assertEqual([i for i in result["issues"] if i["level"] == "fail"], [])

    def test_empty_input(self):
        self.assertIn("error", analyse(""))

    def test_short_input(self):
        self.assertIn("error", analyse("One short sentence."))

    def test_json_shape(self):
        result = analyse(HUMAN_SAMPLE)
        for key in ("verdict", "score", "metrics", "issues"):
            self.assertIn(key, result)
        for key in ("words", "sentence_len_sd", "figures_per_1000w", "flesch"):
            self.assertIn(key, result["metrics"])

    def test_flat_rhythm_needs_enough_sentences(self):
        # Five same-length sentences must not trip the rhythm check on their own;
        # the check needs a real sample to be meaningful.
        text = " ".join(["The system is fine and it works well today."] * 5)
        result = analyse(text)
        codes = {i["code"] for i in result["issues"]}
        self.assertNotIn("flat-rhythm", codes)

    def test_deliberate_repetition_is_reported_not_scored(self):
        # A piece that keeps returning to its subject must not lose points for it.
        text = HUMAN_SAMPLE + "\n\n" + ("The vendor bundle was 38 KB compressed and that was the point. " * 3)
        result = analyse(text)
        repeats = [i for i in result["issues"] if i["code"] == "repeats"]
        self.assertTrue(all(i["level"] == "info" for i in repeats))
        self.assertEqual(result["verdict"], "PASS", result["issues"])


if __name__ == "__main__":
    unittest.main()
