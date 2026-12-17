import http from 'k6/http';
import { check } from 'k6';
import { jwtOf } from '/perf/tokens.js';

// ---------------------------------------------------------------------------
// E-learning module of the k6 load test: one handler per operation of /elearning, composed by /load-test.js (which
// owns the coverage gate, the scenarios and the thresholds), plus the catalogue rush.
//
// The learner handlers run as user 2 (the default caller of `crud`) on the course seeded by init-test.sql, the
// administration handlers as the Admin on courses they create and delete themselves; the reads of the rush run as the
// learners seeded by init-perf.sql.
// ---------------------------------------------------------------------------

// The coverage of /load-test.js, given once at init: the handlers build their URLs with it.
let coverage;
export function bind(sharedCoverage) {
  coverage = sharedCoverage;
}

// The tokens of the seeded callers come from /perf/tokens.js (one shared copy for the whole run).
const USER_ID = __ENV.PERF_USER_ID || '2';
// E-learning formation seeded by init-test.sql.
const FIXTURE_COURSE_ID = '4';
const FIXTURE_CHAPTER_ID = '11';
const FIXTURE_CONTENT_ID = '27';
// Rows of init-perf.sql: learners 200001..202000; learner of rank i is enrolled in the 15 formations
// 5000 + (i + 20k) % 300, k = 0..14.
const LEARNERS = { first: 200001, count: 2000, formations: 15 };



function bearer(token) {
  return { Authorization: `Bearer ${token}` };
}

const learnerTokens = {};
/** A random seeded learner: its id, `Authorization` header and the ids of its formations. */
function randomLearner() {
  const rank = Math.floor(Math.random() * LEARNERS.count);
  const id = LEARNERS.first + rank;
  if (!learnerTokens[id]) learnerTokens[id] = bearer(jwtOf(id));
  const formations = new Set();
  for (let k = 0; k < LEARNERS.formations; k += 1) formations.add(String(5000 + ((rank + 20 * k) % 300)));
  return { id, headers: learnerTokens[id], formations };
}

function json(response) {
  try {
    return response.json();
  } catch (_) {
    return null;
  }
}

/** The catalogue of `learner`: its own profile and a full first page of its own formations. */
function checkCatalog(response, learner, prefix) {
  return check(response, {
    [`${prefix} 200`]: (r) => r.status === 200,
    [`${prefix} lists the learner formations`]: (r) => {
      const body = json(r) || {};
      const courses = (body.catalog || {}).courses || [];
      return r.status === 200 && (body.user || {}).id === String(learner.id) && courses.length === 10
        && courses.every((course) => learner.formations.has(String(course.id)));
    },
  });
}

// The admin course routes take the whole course: a mandatory course past its deadline, one chapter of a link and a quiz.
function courseBody(title) {
  return {
    title,
    description: 'Course created by the k6 load test',
    category: 'Integration',
    level: 'beginner',
    mandatory: true,
    deadline: '2020-01-31',
    details: {
      title,
      description: 'Course created by the k6 load test',
      chapters: [{
        id: 'new-chapter',
        title: 'Introduction',
        contents: [
          { id: 'new-link', title: 'CNIL', type: 'link', href: 'https://www.cnil.fr/', duration: '10 min' },
          { id: 'new-quiz', title: 'Quiz', type: 'quiz', duration: '5 min', required: false },
        ],
      }],
    },
  };
}

const SETUP = { tags: { op: 'setup' } };

/** A course of the administrator, created for one handler: its id. */
function createCourse(data) {
  const response = http.post(coverage.url('POST /elearning/admin/courses'), JSON.stringify(courseBody('k6 scratch course')), {
    headers: Object.assign({ 'Content-Type': 'application/json' }, data.admin),
    tags: SETUP.tags,
  });
  check(response, { 'setup course 201': (r) => r.status === 201 });
  return (json(response) || {}).id;
}

function deleteCourse(data, courseId) {
  if (!courseId) return;
  const response = http.del(coverage.url('DELETE /elearning/admin/courses/{courseId}', { courseId }), null, { headers: data.admin, tags: SETUP.tags });
  check(response, { 'cleanup course 200': (r) => r.status === 200 });
}

// The user completes the seeded chapter once per VU: the completion is kept upstream, so the attestation and the
// rating answer 200 whatever ran before.
let completedOnce = false;
function ensureCompleted(headers) {
  if (completedOnce) return;
  const op = 'POST /elearning/courses/{courseId}/contents/{contentId}/complete';
  const response = http.post(
    coverage.url(op, { courseId: FIXTURE_COURSE_ID, contentId: FIXTURE_CONTENT_ID }),
    JSON.stringify({ chapterId: FIXTURE_CHAPTER_ID, completed: true }),
    { headers: Object.assign({ 'Content-Type': 'application/json' }, headers), tags: SETUP.tags },
  );
  completedOnce = check(response, { 'setup completion 200': (r) => r.status === 200 });
}

function isPdf(r) {
  return r.status === 200 && String(r.headers['Content-Type'] || '').includes('application/pdf');
}

export const handlers = {
  // --- Admin: courses (MAIR-1150), on courses the handlers create ---
  'POST /elearning/admin/courses': ({ request, data }) => {
    const response = request({ body: courseBody('k6 course'), headers: data.admin });
    check(response, { 'create course 201': (r) => r.status === 201 && /^[1-9][0-9]*$/.test((json(r) || {}).id) });
    deleteCourse(data, (json(response) || {}).id);
  },
  // Signing the upload of a course file writes nothing (the API only signs, locally).
  'POST /elearning/admin/uploads': ({ request, data }) => {
    const body = { type: 'pdf', fileName: 'k6.pdf', contentType: 'application/pdf', sizeBytes: 1024 };
    check(request({ body, headers: data.admin }), {
      'sign upload 201': (r) => r.status === 201 && typeof (json(r) || {}).uploadKey === 'string',
    });
  },
  'DELETE /elearning/admin/courses/{courseId}': ({ request, data }) => {
    const courseId = createCourse(data);
    check(request({ path: { courseId }, headers: data.admin }), {
      'delete course 200': (r) => r.status === 200 && (json(r) || {}).deleted === true,
    });
  },
  'PATCH /elearning/admin/courses/{courseId}': ({ request, data }) => {
    const courseId = createCourse(data);
    // The PATCH body is the course the front edits, its id included (ElearningCourse), unlike the POST body.
    check(request({ path: { courseId }, body: Object.assign({ id: courseId }, courseBody('k6 course, patched')), headers: data.admin }), {
      'patch course 200': (r) => r.status === 200 && (json(r) || {}).id === courseId,
    });
    deleteCourse(data, courseId);
  },
  'POST /elearning/admin/courses/{courseId}/reminders': ({ request, data }) => {
    const courseId = createCourse(data);
    check(request({ path: { courseId }, body: {}, headers: data.admin }), {
      'reminders 200': (r) => r.status === 200 && typeof (json(r) || {}).sent === 'number',
    });
    deleteCourse(data, courseId);
  },
  // --- Admin: enrolment (MAIR-817): the seeded agent on the course 4 it is enrolled in (reads), on courses the handlers
  // create and delete (writes) ---
  'GET /elearning/admin/agents': ({ request, data }) =>
    check(request({ query: { limit: 20 }, headers: data.admin }), {
      'agents 200': (r) => r.status === 200,
      'agents list the seeded agent': (r) => r.status === 200 && ((json(r) || {}).agents || []).some((agent) => agent.userId === USER_ID),
    }),
  'GET /elearning/admin/courses/{courseId}/learners': ({ request, data }) =>
    check(request({ path: { courseId: FIXTURE_COURSE_ID }, query: { limit: 5 }, headers: data.admin }), {
      'learners 200': (r) => r.status === 200,
      // Ordered by name: the seeded agent is counted in `total`, not necessarily on the first page of the perf seed.
      'learners count the seeded agents': (r) => r.status === 200 && ((json(r) || {}).total || 0) >= 1 && ((json(r) || {}).learners || []).length >= 1,
    }),
  'POST /elearning/admin/courses/{courseId}/learners': ({ request, data }) => {
    const courseId = createCourse(data);
    check(request({ path: { courseId }, body: { userIds: [USER_ID] }, headers: data.admin }), {
      'enrol learners 200': (r) => r.status === 200 && JSON.stringify((json(r) || {}).enrolled) === JSON.stringify([USER_ID]),
    });
    deleteCourse(data, courseId);
  },
  'DELETE /elearning/admin/courses/{courseId}/learners/{userId}': ({ request, data }) => {
    const courseId = createCourse(data);
    const enrol = http.post(
      coverage.url('POST /elearning/admin/courses/{courseId}/learners', { courseId }),
      JSON.stringify({ userIds: [USER_ID] }),
      { headers: Object.assign({ 'Content-Type': 'application/json' }, data.admin), tags: SETUP.tags },
    );
    check(enrol, { 'setup enrolment 200': (r) => r.status === 200 });
    check(request({ path: { courseId, userId: USER_ID }, headers: data.admin }), {
      'remove learner 200': (r) => r.status === 200 && (json(r) || {}).removed === true,
    });
    deleteCourse(data, courseId);
  },
  'GET /elearning/admin/stats': ({ request, data }) =>
    check(request({ headers: data.admin }), {
      'stats 200': (r) => r.status === 200,
      'stats list the courses': (r) => r.status === 200 && Array.isArray((json(r) || {}).byCourse) && (json(r) || {}).byCourse.length > 0,
    }),

  // --- Learner ---
  'GET /elearning/catalog': ({ request }) => {
    const learner = randomLearner();
    checkCatalog(request({ query: { status: 'all', page: 1, pageSize: 10 }, headers: learner.headers }), learner, 'catalog');
  },
  'POST /elearning/courses/{courseId}/contents/{contentId}/complete': ({ request }) =>
    check(
      request({
        path: { courseId: FIXTURE_COURSE_ID, contentId: FIXTURE_CONTENT_ID },
        body: { chapterId: FIXTURE_CHAPTER_ID, completed: true },
      }),
      { 'complete content 200': (r) => r.status === 200 },
    ),
  'GET /elearning/profile': ({ request }) => {
    const learner = randomLearner();
    check(request({ headers: learner.headers }), {
      'profile 200': (r) => r.status === 200,
      'profile is the learner': (r) => r.status === 200 && ((json(r) || {}).user || {}).id === String(learner.id),
    });
  },
  'POST /elearning/courses/{courseId}/rating': ({ request, data }) => {
    ensureCompleted(data.user);
    check(request({ path: { courseId: FIXTURE_COURSE_ID }, body: { rating: 5 } }), {
      'rating 200': (r) => r.status === 200 && (json(r) || {}).myRating === 5,
    });
  },
  // MAIR-1433: the user publishes a written review of the course they completed (an upsert), then reads it back.
  'POST /elearning/courses/{courseId}/reviews': ({ request, data }) => {
    ensureCompleted(data.user);
    check(request({ path: { courseId: FIXTURE_COURSE_ID }, body: { rating: 5, comment: 'Formation claire et utile.' } }), {
      'review 200': (r) => r.status === 200 && (json(r) || {}).comment === 'Formation claire et utile.',
    });
  },
  'GET /elearning/courses/{courseId}/reviews': ({ request, data }) => {
    ensureCompleted(data.user);
    check(request({ path: { courseId: FIXTURE_COURSE_ID } }), {
      'reviews 200': (r) => r.status === 200 && Array.isArray((json(r) || {}).reviews),
    });
  },
  'GET /elearning/courses/{courseId}/certificate': ({ request, data }) => {
    ensureCompleted(data.user);
    check(request({ path: { courseId: FIXTURE_COURSE_ID } }), { 'certificate 200 PDF': isPdf });
  },
  'GET /elearning/certificates': ({ request, data }) => {
    ensureCompleted(data.user);
    check(request({}), { 'certificates 200 PDF': isPdf });
  },
  'GET /elearning/courses/{courseId}/chapters/{chapterId}/contents/{contentId}/file': ({ request }) =>
    check(request({ path: { courseId: FIXTURE_COURSE_ID, chapterId: FIXTURE_CHAPTER_ID, contentId: FIXTURE_CONTENT_ID } }), {
      'file 200': (r) => r.status === 200 && /^https:\/\//.test((json(r) || {}).url || ''),
    }),
  'GET /elearning/training-time': ({ request }) => {
    const learner = randomLearner();
    check(request({ headers: learner.headers }), {
      'training time 200': (r) => r.status === 200,
      'training time lists the learner formations': (r) => r.status === 200
        && ((json(r) || {}).courses || []).every((course) => learner.formations.has(String(course.id))),
    });
  },
  'POST /elearning/courses/{courseId}/start': ({ request }) =>
    check(request({ path: { courseId: FIXTURE_COURSE_ID }, body: { source: 'catalog' } }), {
      'start 200': (r) => r.status === 200,
    }),
};

export function catalogRush() {
  const learner = randomLearner();
  const op = 'GET /elearning/catalog';
  checkCatalog(
    http.get(coverage.url(op, {}, { status: 'all', page: 1, pageSize: 10 }), { headers: learner.headers, tags: { op: 'catalog_rush' } }),
    learner,
    'rush catalog',
  );
}

/** Scenarios this module adds to `reads` and `crud` when it is the one under test (K6_MODULE=elearning). */
export function scenarios(profile) {
  return {
    catalog_rush: {
      executor: 'constant-arrival-rate',
      exec: 'catalogRush',
      startTime: '1m', // once the reads are at their peak
      rate: profile.rushRate,
      timeUnit: '1s',
      duration: '1m',
      preAllocatedVUs: 30,
      maxVUs: 200,
    },
  };
}

export const thresholds = { 'http_req_duration{op:catalog_rush}': ['p(95)<600'] };
