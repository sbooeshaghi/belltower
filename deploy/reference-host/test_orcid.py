"""Direct ORCID's documented HTTP exchange, exercised through browser routes."""

from unittest.mock import AsyncMock, patch
from urllib.parse import parse_qs, urlencode, urlsplit

from aiohttp import web

from gateway import COOKIE, FLOW
from identity import Orcid
from test_host import HostedCase, ORIGIN, OWNER


class DirectSignIn(HostedCase):
    def signin(self, issuer):
        return Orcid(issuer, "APP-TEST", "fixture-client-secret")

    async def start(self, dest="/workspace"):
        res = await self.client.get(
            "/auth/start", params={"next": dest}, allow_redirects=False
        )
        auth = urlsplit(res.headers["Location"])
        query = parse_qs(auth.query)
        self.assertEqual(auth.path, "/oauth/authorize")
        self.assertEqual(
            query,
            {
                "response_type": ["code"],
                "client_id": ["APP-TEST"],
                "scope": ["/authenticate"],
                "redirect_uri": [ORIGIN + "/auth/callback"],
                "state": query["state"],
            },
        )
        self.assertEqual(len(query["state"]), 1)
        self.assertEqual(res.cookies[FLOW]["samesite"], "Lax")
        self.assertTrue(res.cookies[FLOW]["secure"])
        return query["state"][0], {"Cookie": FLOW + "=" + res.cookies[FLOW].value}

    async def test_two_people_sign_in_and_join_the_same_workspace(self):
        guest = "0000-0000-0000-001X"
        users = {
            "Q70Y3A": (guest, None),
            "AB12CD": (OWNER, "Ada"),
            "EF34GH": (guest, "Lin"),
        }
        redeemed = []

        async def token(request):
            self.assertEqual(request.headers["Accept"], "application/json")
            form = dict(await request.post())
            code = form.pop("code")
            self.assertEqual(
                form,
                {
                    "grant_type": "authorization_code",
                    "client_id": "APP-TEST",
                    "client_secret": "fixture-client-secret",
                    "redirect_uri": ORIGIN + "/auth/callback",
                },
            )
            subject, name = users[code]
            redeemed.append(code)
            return web.json_response(
                dict(orcid=subject, name=name, access_token="unused-orcid-token")
            )

        self.provider_routes["POST", "/oauth/token"] = token
        # The public profile supplies the full name. A private profile
        # falls back to the sign-in name. Never contact ORCID from the fixture.
        public = patch.object(self.app["http"], "get")
        lookup = public.start()
        self.addCleanup(public.stop)
        async def details():
            if lookup.call_args.args[0].endswith("/" + OWNER + "/personal-details"):
                return {"name": {
                    "given-names": {"value": "Ada Marie"},
                    "family-name": {"value": "King Lovelace"},
                }}
            return {"name": None}
        response = lookup.return_value.__aenter__.return_value
        response.status = 200
        response.json = AsyncMock(side_effect=details)
        welcome = await (await self.client.get("/")).text()
        self.assertIn("Sign in with ORCID</a>", welcome)
        self.assertNotIn("author.link", welcome)

        async def login(code, dest="/workspace"):
            state, browser = await self.start(dest)
            path = "/auth/callback?" + urlencode(
                {"code": code, "state": state, "orcid": OWNER}
            )
            self.assertEqual((await self.client.get(path)).status, 400)
            reply = await self.client.get(path, headers=browser, allow_redirects=False)
            self.assertEqual(reply.status, 303)
            self.assertEqual(reply.headers["Location"], dest)
            self.assertTrue(reply.cookies[COOKIE]["httponly"])
            self.assertEqual((await self.client.get(path, headers=browser)).status, 400)
            return {
                "Cookie": COOKIE + "=" + reply.cookies[COOKIE].value,
                "Origin": ORIGIN,
            }

        await login("Q70Y3A")
        self.assertEqual(self.store.workspaces(guest), [])
        owner = await login("AB12CD")
        self.assertEqual(lookup.call_args.args[0], f"https://pub.orcid.org/v3.0/{OWNER}/personal-details")
        self.assertEqual(lookup.call_args.kwargs["headers"], {"Accept": "application/json"})
        space = self.store.workspaces(OWNER)[0]["id"]
        invite = await (
            await self.client.post(f"/api/spaces/{space}/invite", headers=owner)
        ).json()
        dest = urlsplit(invite["url"]).path
        teammate = await login("EF34GH", dest)
        joined = await self.client.post(dest, headers=teammate, allow_redirects=False)
        self.assertEqual(joined.status, 303)
        for browser in (owner, teammate):
            hosted = (
                await (await self.client.get("/api/workspace", headers=browser)).json()
            )["hosted"]
            self.assertEqual(hosted["space"], space)
            self.assertEqual({u["name"] for u in hosted["members"]}, {"Ada Marie King Lovelace", "Lin"})
        self.assertEqual(redeemed, list(users))
        self.assertNotIn(b"unused-orcid-token", self.store.path.read_bytes())

    async def test_cancelled_or_unverified_signin_creates_no_session(self):
        async def token(_):
            return web.json_response({"orcid": "unverified", "name": "Ada"})

        self.provider_routes["POST", "/oauth/token"] = token
        for query, status in [
            ({"error": "access_denied"}, 200),
            ({"code": "invalid"}, 401),
            ({"code": "123456", "iss": ORIGIN}, 401),
        ]:
            state, browser = await self.start()
            response = await self.client.get(
                "/auth/callback", params={**query, "state": state}, headers=browser
            )
            self.assertEqual(response.status, status)
            self.assertNotIn(COOKIE, response.cookies)
        self.assertEqual(self.store.workspaces(OWNER), [])
