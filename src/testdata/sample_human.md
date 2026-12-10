# Why our checkout page was slow, and what fixed it

For eleven months our checkout took 6.4 seconds to become interactive on a Moto G Power. We knew the number because a support agent had started asking every customer who complained about the spinner to send a screen recording, and by March we had 41 of them. Two thirds showed the same thing: the page painted, then froze.

The cause was not the framework. We had spent a sprint blaming it anyway.

The real problem sat in a third-party script that loaded after our own bundle and then rewrote the payment form. On desktop it cost 200 ms. On a mid-range phone it cost 3.1 seconds, because the script blocked the main thread while the browser was still parsing our own JavaScript. If you want the short version: one vendor file, loaded at the wrong moment.

We moved it into a web worker and deferred the form rewrite until after the first paint. Interactive time fell to 1.9 seconds. Conversion on mobile rose 8.4% over the following six weeks, which is roughly what we expected and less than the vendor promised.

## What we would do differently

Measure on the phone your customers actually hold. Our lab desktop score was 96 the whole time the mobile experience was failing, and nobody looked at the field data because the lab number felt better.

Ask what a script does, not how big it is. The vendor bundle was 38 KB compressed, which is nothing. Size was never the issue.
