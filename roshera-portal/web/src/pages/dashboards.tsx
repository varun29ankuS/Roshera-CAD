import { useCallback, useEffect, useState } from 'react';
import { Link } from 'react-router';
import { api, errorMessage } from '../api';
import { Badge, Kicker, Loading, Notice, Unread } from '../components/ui';
import { formatDate, groupVendorJobs, JOB_STATUS, vendorHeaderBadges, VENDOR_GROUPS } from '../lib/status';
import { useAccount, useLiveRefresh } from '../session';
import type { JobListItem, OwnerJobListItem, VendorJobListItem } from '../types';

function useJobs(): { jobs: JobListItem[] | null; error: string | null } {
  const [jobs, setJobs] = useState<JobListItem[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(() => {
    api
      .get<JobListItem[]>('/api/jobs')
      .then((list) => {
        setJobs(list);
        setError(null);
      })
      .catch((err: unknown) => setError(errorMessage(err)));
  }, []);
  useEffect(load, [load]);
  useLiveRefresh(null, load);
  return { jobs, error };
}

export function OwnerJobTable({ jobs, showClient }: { jobs: OwnerJobListItem[]; showClient: boolean }) {
  return (
    <div className="table-wrap">
      <table className="jobs">
        <thead>
          <tr>
            <th scope="col">Job</th>
            {showClient && <th scope="col">Client</th>}
            <th scope="col">Status</th>
            <th scope="col">Shops</th>
            <th scope="col">Quotes</th>
            <th scope="col">Needed by</th>
            {!showClient && <th scope="col">Unread</th>}
          </tr>
        </thead>
        <tbody>
          {jobs.map((j) => (
            <tr key={j.id}>
              <td data-label="Job">
                <Link to={`/jobs/${j.id}`}>{j.title}</Link>
              </td>
              {showClient && <td data-label="Client">{j.clientCompany}</td>}
              <td data-label="Status">
                <Badge tone={JOB_STATUS[j.status].tone}>{JOB_STATUS[j.status].label}</Badge>
              </td>
              <td data-label="Shops">{j.vendorCount}</td>
              <td data-label="Quotes">{j.quoteCount}</td>
              <td data-label="Needed by">{j.neededBy === null ? '—' : formatDate(j.neededBy)}</td>
              {!showClient && (
                <td data-label="Unread">
                  <Unread count={j.unread} />
                </td>
              )}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function ClientDashboard() {
  const account = useAccount();
  const { jobs, error } = useJobs();
  return (
    <>
      <div className="page-head">
        <div>
          <Kicker>{account.company}</Kicker>
          <h1>My jobs</h1>
        </div>
        <Link className="btn primary" to="/jobs/new">
          New job
        </Link>
      </div>
      {error !== null && <Notice tone="bad">{error}</Notice>}
      {jobs === null && error === null && <Loading what="your jobs" />}
      {jobs !== null && jobs.length === 0 && (
        <div className="empty">
          <h2>No jobs yet</h2>
          <p>Start a job with your STEP files or drawings, choose shops, and compare their quotes here.</p>
          <Link className="btn primary" to="/jobs/new">
            Start your first job
          </Link>
        </div>
      )}
      {jobs !== null && jobs.length > 0 && (
        <OwnerJobTable jobs={jobs.filter((j): j is OwnerJobListItem => j.access !== 'vendor')} showClient={false} />
      )}
    </>
  );
}

export function VendorDashboard() {
  const account = useAccount();
  const { jobs, error } = useJobs();
  const groups = jobs === null ? null : groupVendorJobs(jobs.filter((j): j is VendorJobListItem => j.access === 'vendor'));
  return (
    <>
      <div className="page-head">
        <div>
          <Kicker>{account.company}</Kicker>
          <h1>Jobs for you</h1>
        </div>
      </div>
      {error !== null && <Notice tone="bad">{error}</Notice>}
      {groups === null && error === null && <Loading what="your jobs" />}
      {jobs !== null && jobs.length === 0 && (
        <div className="empty">
          <h2>No jobs yet</h2>
          <p>When a client sends you a job, it appears here and you get an email.</p>
        </div>
      )}
      {groups !== null &&
        jobs !== null &&
        jobs.length > 0 &&
        VENDOR_GROUPS.map(({ key, title }) =>
          groups[key].length === 0 ? null : (
            <section key={key} className="group" aria-labelledby={`group-${key}`}>
              <h2 id={`group-${key}`}>
                {title} <span className="count mono">{groups[key].length}</span>
              </h2>
              <ul className="cards-list">
                {groups[key].map((j) => (
                  <li key={j.id}>
                    <Link className="job-card" to={`/jobs/${j.id}`}>
                      <span className="title">
                        {j.title} <Unread count={j.unread} />
                      </span>
                      <span className="muted">{j.clientCompany}</span>
                      <span className="badges">
                        {vendorHeaderBadges(j.status, j.myStatus).map((b) => (
                          <Badge key={b.label} tone={b.tone}>
                            {b.label}
                          </Badge>
                        ))}
                        {j.neededBy !== null && <span className="muted mono">needed by {formatDate(j.neededBy)}</span>}
                      </span>
                    </Link>
                  </li>
                ))}
              </ul>
            </section>
          ),
        )}
    </>
  );
}
