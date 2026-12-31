import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import radarr_editions as editions


class EditionTest(unittest.TestCase):
    def test_evidence_belongs_to_the_physical_cut(self):
        self.assertEqual(
            editions.choose(
                "Unrated", ["A Movie (2010) Unrated Extended"], "A Movie", 2010
            ),
            "Unrated Extended",
        )
        self.assertEqual(
            editions.choose(None, ["A.Movie.1974.40th.Anniversary"], "A Movie", 1974),
            "40th Anniversary",
        )
        self.assertIsNone(
            editions.choose(
                None,
                ["A Movie 2 (2010) {edition-Extended}", "A Movie (2009) Unrated"],
                "A Movie",
                2010,
            )
        )
        self.assertIsNone(
            editions.choose(None, ["Extended (2010) [1080p]"], "Extended", 2010)
        )
        with self.assertRaisesRegex(ValueError, "Conflicting"):
            editions.choose(
                "Theatrical", ["A Movie (2010) {edition-Extended}"], "A Movie", 2010
            )

    def test_legacy_names_keep_cuts_after_ids_and_punctuation(self):
        for name, label in [
            ("A Movie (2010) Director's Cut [1080p].mkv", "Director's Cut"),
            ("A Movie (2010) {tmdb-1} Extended [BluRay].mkv", "Extended"),
            ("A.Movie.2010.Directors.Cut.mkv", "Director's Cut"),
        ]:
            self.assertEqual(editions.evidence(name, "A Movie", 2010), label)

    def test_event_source_requires_the_matching_radarr_history_file(self):
        src = "/incoming/A Movie (2010) {edition-Festival}.mkv"
        path = Path("/library/A Movie.mkv")
        data = dict(fileId="9", importedPath=str(path), droppedPath=src)

        def history(route):
            self.assertEqual(route, "history/movie?movieId=1&eventType=3")
            return [dict(movieId=1, data=data)]

        self.assertIsNone(editions.verified_event_source(history, 1, 5, path, src))
        self.assertEqual(editions.verified_event_source(history, 1, 9, path, src), src)

    def test_title_alias_and_custom_edition_survive_a_rescan(self):
        self.assertEqual(
            editions.choose(
                None,
                [],
                "Signal",
                2010,
                verified_filename="Le Signal (2010) {edition-Festival Print}.mkv",
            ),
            "Festival Print",
        )
        self.assertEqual(
            editions.choose(
                "Theatrical Cut", ["Signal (2010) Theatrical"], "Signal", 2010
            ),
            "Theatrical Cut",
        )
        self.assertEqual(
            editions.choose(None, ["Signal 40th Anniversary"], "Signal", 2010),
            "40th Anniversary",
        )

    def test_radarr_renames_only_the_selected_file_and_refuses_collisions(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "A Movie (2010) [1080p].mkv"
            target = root / "A Movie (2010) {edition-Unrated Extended} [1080p].mkv"
            source.write_bytes(b"media")
            file = dict(
                id=5,
                movieId=1,
                path=str(source),
                size=5,
                edition="Unrated",
                sceneName="A.Movie.2010.Unrated.Extended",
            )
            jobs = []

            def api(route, method="GET", payload=None):
                if route == "movie/1":
                    return dict(
                        id=1, movieFileId=5, title="A Movie", year=2010, path=str(root)
                    )
                if route == "moviefile/5":
                    return file.copy()
                if route == "config/naming":
                    return dict(
                        renameMovies=True,
                        standardMovieFormat="{edition-{Edition Tags}}",
                    )
                if route == "moviefile/bulk":
                    self.assertEqual(
                        (method, payload),
                        ("PUT", [{"id": 5, "edition": "Unrated Extended"}]),
                    )
                    file.update(edition=payload[0]["edition"])
                    return
                if route == "rename?movieId=1":
                    return [
                        dict(
                            movieId=1,
                            movieFileId=5,
                            existingPath=source.name,
                            newPath=target.name,
                        )
                    ]
                if route == "command" and method == "POST":
                    self.assertEqual(
                        payload, dict(name="RenameFiles", movieId=1, files=[5])
                    )
                    jobs.append(dict(name="RenameFiles", status="queued", body=payload))
                    return
                if route == "command":
                    return jobs
                self.fail(route)

            with patch.object(editions, "container_title", return_value=None):
                self.assertEqual(
                    editions.reconcile(api, 1, 5, str(target)), "Superseded path"
                )
                source.with_suffix(".en.srt").touch()
                sibling = target.with_suffix(".en.srt")
                sibling.touch()
                with self.assertRaisesRegex(ValueError, "companion"):
                    editions.reconcile(api, 1, 5, str(source))
                self.assertFalse(jobs)
                sibling.unlink()
                for _ in range(2):
                    self.assertEqual(
                        editions.reconcile(api, 1, 5, str(source)), str(target)
                    )
                self.assertEqual(len(jobs), 1)
                source.rename(target)
                file.update(path=str(target))
                self.assertEqual(
                    editions.reconcile(api, 1, 5, str(target)), "Already named"
                )


if __name__ == "__main__":
    unittest.main()
