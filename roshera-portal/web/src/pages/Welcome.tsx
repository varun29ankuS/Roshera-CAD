import { Link } from 'react-router';
import { Brand } from '../components/Layout';
import partDrawing from '../assets/bearing-block-drawing.webp';
import partRender from '../assets/bearing-block.webp';
import quotesShot from '../assets/quotes-side-by-side.webp';

/**
 * The portal's front door, for signed-out visitors at the bare address: what it is, the two doors
 * in (clients and shops), how a job goes, why it is safe, and a real example job.
 *
 * Every picture is genuine output, nothing drawn by hand: a bearing block modelled with Roshera's
 * geometry engine, rendered from the engine's own mesh, its sheet as the drawing engine made it
 * (raster of its SVG sheet), and a screenshot of that part's quotes on a
 * test portal. The shop and client names and the prices in it are illustrative.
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
          <Showcase />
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

/** The example job: the part and its drawing, layered, then the quotes it got. */
function Showcase() {
  return (
    <div className="show">
      <figure className="show-part" aria-labelledby="show-part-cap">
        <figcaption id="show-part-cap">
          <b>Modelled and drawn by Roshera</b>
          <span>A bearing block from our own geometry engine: the 3D part and its drawing, as a client sends them.</span>
        </figcaption>
        <div className="show-stage">
          <img
            className="show-sheet"
            src={partDrawing}
            width={1400}
            height={990}
            fetchPriority="high"
            alt="The bearing block's drawing, sheet RP-1001: section, front, right, top and isometric views with dimensions, a hole table and the title block."
          />
          <img
            className="show-render"
            src={partRender}
            width={960}
            height={654}
            alt="The bearing block in machined aluminium: a base plate with rounded corners and four counterbored bolt holes, and a round boss with a keyed bore."
          />
        </div>
      </figure>
      <figure className="show-quotes" aria-labelledby="show-quotes-cap">
        <img
          src={quotesShot}
          width={1200}
          height={594}
          loading="lazy"
          decoding="async"
          alt="Three quotes for the bearing block side by side: Shop A, 38,500 rupees in 14 days, marked lowest price; Shop B, 42,000 rupees in 8 days, marked shortest lead time; Shop C, 46,800 rupees in 12 days."
        />
        <figcaption id="show-quotes-cap">
          <b>Quotes side by side, as the client sees them</b>
          <span>A screenshot of the portal. Shop names and prices are illustrative.</span>
        </figcaption>
      </figure>
    </div>
  );
}
