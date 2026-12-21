import { Link } from 'react-router';
import { Brand } from '../components/Layout';

/**
 * The portal's front door, for signed-out visitors at the bare address: what it is, the two doors
 * in (clients and shops), how a job goes, why it is safe, and a drawn example of the workspace.
 * Everything in the example is illustrative: no real companies, prices or people.
 */
export function Welcome() {
  return (
    <div className="welcome">
      <header className="wl-bar">
        <Brand />
        <nav className="wl-nav" aria-label="Account">
          <Link to="/signup?as=vendor" className="wl-navlink">
            Join as a shop
          </Link>
          <Link to="/signin" className="btn small ghost">
            Sign in
          </Link>
        </nav>
      </header>

      <main id="main">
        <section className="wl-hero" aria-labelledby="wl-h">
          <div className="wl-copy">
            <h1 id="wl-h">Get parts made by shops you can talk to directly.</h1>
            <p className="wl-lead">
              Clients and machine shops work together here: the 3D file and drawing, the quotes side by side, and one conversation with each shop, all in one place.
            </p>
            <div className="wl-doors">
              <Link to="/signup?as=client" className="door">
                <b>I need parts made</b>
                <span>Send your STEP file and drawing to shops you choose, and compare their quotes.</span>
              </Link>
              <Link to="/signup?as=vendor" className="door">
                <b>I make parts</b>
                <span>Receive jobs with the model and drawing, quote once, talk to the client.</span>
              </Link>
            </div>
            <p className="wl-signin">
              Already on the portal? <Link to="/signin">Sign in</Link>
            </p>
          </div>
          <Example />
        </section>

        <section className="wl-how" aria-labelledby="how-h">
          <h2 id="how-h">How a job goes</h2>
          <ol className="route">
            <li>
              <i aria-hidden="true" />
              <b>Upload the STEP file and drawing</b>
              <span>With material, quantity and the date you need the parts by.</span>
            </li>
            <li>
              <i aria-hidden="true" />
              <b>Send it to the shops you choose</b>
              <span>Filter approved shops by process and city.</span>
            </li>
            <li>
              <i aria-hidden="true" />
              <b>Compare quotes side by side</b>
              <span>Price, lead time and notes, with the lowest and the fastest marked.</span>
            </li>
            <li>
              <i aria-hidden="true" />
              <b>Award, and talk to the shop directly</b>
              <span>One conversation per shop, with files, right through to delivery.</span>
            </li>
          </ol>
        </section>

        <section className="wl-two">
          <div className="wl-safe" aria-labelledby="safe-h">
            <h2 id="safe-h">Why it is safe</h2>
            <ul>
              <li>
                <b>Every account is approved by Roshera.</b> Nobody sees a job until we have checked who they are.
              </li>
              <li>
                <b>Shops never see each other.</b> Not each other’s quotes, not each other’s names, not each other’s messages.
              </li>
              <li>
                <b>Your files go only to the shops you choose.</b> Downloads are checked against the job every time.
              </li>
            </ul>
          </div>
          <div className="wl-shops" aria-labelledby="shops-h">
            <h2 id="shops-h">For machine shops</h2>
            <p>
              Requests arrive with the 3D file and the drawing, so you can quote from the real part rather than a phone call. You quote once, revise if
              needed, and talk to the client directly. Works on your phone on the shop floor.
            </p>
            <Link to="/signup?as=vendor" className="btn">
              Join as a shop
            </Link>
          </div>
        </section>

        <section className="wl-next" aria-labelledby="next-h">
          <h2 id="next-h" className="sr-only">
            Coming next
          </h2>
          <p>
            <span className="chip amber">Coming</span> Automatic checks on every uploaded part: that the model is a sound solid, flags on what will be hard to
            make, and the drawing checked against the model. Not part of the portal yet.
          </p>
        </section>
      </main>

      <footer className="wl-foot">
        <span>Roshera parts portal</span>
        <a href="https://roshera.tech">roshera.tech</a>
        <a href="mailto:info@roshera.tech">info@roshera.tech</a>
      </footer>
    </div>
  );
}

/** A drawn miniature of the workspace with an example job. Not a screenshot; every name is illustrative. */
function Example() {
  return (
    <figure className="example" aria-labelledby="ex-cap">
      <div className="ex-sheet" aria-hidden="true">
        <svg className="ex-part" viewBox="0 0 240 120" focusable="false">
          <path className="ex-outline" d="M20 96 H150 V70 H200 V24 H170 V48 H120 V96" />
          <circle className="ex-outline" cx="185" cy="36" r="6" />
          <path className="ex-dim" d="M20 108 H200 M20 103 V113 M200 103 V113" />
          <path className="ex-centre" d="M185 22 V50 M171 36 H199" />
        </svg>
        <span className="ex-note">bracket_revB.step
          <br />
          bracket_revB.pdf
        </span>
        <div className="ex-app">
          <div className="ex-rail">
            <span className="ex-rail-h">Jobs</span>
            <span className="ex-ri on">
              <b>Bracket, rev B</b>
              <em>3 quotes · 3 shops</em>
            </span>
            <span className="ex-ri">
              <b>Shaft sleeve</b>
              <em>Out for quotes</em>
            </span>
            <span className="ex-ri">
              <b>Cover plate</b>
              <em>Draft</em>
            </span>
          </div>
          <div className="ex-pane">
            <span className="ex-title">Bracket, rev B</span>
            <span className="ex-facts">Aluminium 6061 × 50</span>
            <span className="ex-files">
              <i className="ft step">STEP</i>
              <i className="ft pdf">PDF</i>
            </span>
            <div className="ex-quotes">
              <span className="ex-q low">
                <em className="ex-flag ok">Lowest price</em>
                <b>Shop A</b>
                <strong>₹18,400</strong>
                <small>12 days</small>
              </span>
              <span className="ex-q fast">
                <em className="ex-flag blue">Shortest lead time</em>
                <b>Shop B</b>
                <strong>₹21,900</strong>
                <small>6 days</small>
              </span>
              <span className="ex-q">
                <em className="ex-flag none">&nbsp;</em>
                <b>Shop C</b>
                <strong>₹24,500</strong>
                <small>15 days</small>
              </span>
            </div>
            <span className="ex-msg">
              <b>Shop B</b> Can we hold ±0.05 on the bore only?
            </span>
          </div>
        </div>
      </div>
      <figcaption id="ex-cap">An example job, as the client sees it: each shop’s quote side by side. Names and prices are illustrative.</figcaption>
    </figure>
  );
}
