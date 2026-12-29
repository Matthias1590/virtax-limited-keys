// The first example of express-session's README, with the store it comes with. Its README warns that this store leaks.
const express = require('express');
const session = require('express-session');
const app = express();
app.use(session({ secret: 'keyboard cat', resave: false, saveUninitialized: true }));
app.get('/', (request, response) => {
    request.session.views = (request.session.views || 0) + 1;
    response.send(`views: ${request.session.views}\n`);
});
app.listen(3000);
